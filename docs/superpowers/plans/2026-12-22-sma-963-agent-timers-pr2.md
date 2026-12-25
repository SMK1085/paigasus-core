# Agent timers, PR 2: the Timers tab of the agents console — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The inbox page of `ts/apps/agents-console` gets a Timers tab. The owner and an admin list the agent timers of the inbox, and pause, resume and cancel them. An admin sees no note and no failure text.

**Architecture:** The tab follows the Memory tab (PR #671): `loadInbox` checks `agents.timers` and lists only for the active tab. Views in `lib/operator-view.ts` drop the private fields by access and format each time on the server. Two Server Actions (list, change) go to the page as props. A client panel holds the rows, sends a change, and reads the list again after `timer-not-active`. The fake host keeps timers with fixed next slots and computes no cron.

**Tech Stack:** Next.js 16, React 19, Connect-ES, zod, vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-21-sma-963-agent-timers-design.md` §6, §8.2, the PR 2 lines of §3 and §7, §9 and §10. Read §2 (N1, A4), §5.2 and §5.3 for the rules that the page shows. PR 1 (backend) is merged in `625ba235`. Do not change Rust code or protos.

## Global Constraints

- `AC` = `ts/apps/agents-console`. `CC` = `ts/packages/paigasus-console-core`. `INBOX` = `AC/app/(console)/orgs/[org]/inboxes/[inbox]`. `SDK` = `ts/packages/paigasus-sdk`.
- **The Global Constraints of `docs/superpowers/plans/2026-12-19-sma-799-pr2-operations.md` and of `docs/superpowers/plans/2026-12-20-sma-799-pr3-memory.md` apply.** Give both sections to each implementer with this one. The bullets here are new or different.
- An admin of a person's inbox gets no note and no failure text, in any page, Flight payload, action result, error or log line (spec A4). The view reads `note` and `failure` only when `accessOf(access).privateState === 'visible'`, whatever the host sent.
- Pause, resume and cancel are for the owner AND the admin (spec §5.3). Only the note and the failure text are owner-only.
- The note, the failure text, the cron text and the zone text are untrusted agent text: React text children only, no link, no Markdown (spec §6, [799]).
- The fake host computes no cron in TypeScript (ADR-0005). A schedule seed carries a fixed list of next slots. A resume takes the first listed slot after the clock of the fake.
- No action redirects or calls `revalidatePath`. No client module imports an action (SMA-976): the page passes them as props. Each file in `AC/lib/` starts with `import 'server-only'`.
- Dynamic pages send `no-store` (`proxy.ts` already does; the e2e test proves it for the new tab). A failure result holds no host message, no note and no failure text.
- No Rust, proto or generated file changes. The capability (`agents.timers`, 14), the reason (`timer-not-active`, 936) and its TS presentation (`from-transport`) exist on `main`.
- Page copy, comments, docs and commits use ASD-STE100 Simplified Technical English. Max 20 words for an instruction, 25 for a description.
- Commits: `feat(ts): …`, `test(ts): …` or `docs(repo): …`, header ≤ 100 characters, body lines ≤ 100, no `#NNN` line in a body, signed, trailer exactly `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. No text closes SMA-963 except the PR body (Task 7).
- Shell: `export PROTO_REPORTER=text PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Install nothing on the host. The controller installs the worktree dependencies before Task 1 (`proto install`, `pnpm -C ts install`).

## Decisions

Marks: **[spec]** is fixed by the spec. **[my call]** is a choice that spec §9 leaves to the builder; the reviewer can change it.

- **D1. The query.** `?tab=timers&timers=live|failed`. A missing or junk value is `live`. The pager keeps `tab` and `timers`. **[my call]** (`status=` is the event filter; a separate name keeps `filterOf` unchanged.)
- **D2. The tab order** Events | Runs | Approvals | Timers | Memory. Hidden without `agents.timers`; `?tab=timers` then shows Events, with no timer call. **[spec]**
- **D3. Page size** `PAGE_SIZE` (50) of `lib/page-token.ts`, with the `pageToken` paging of the other tabs. **[my call]**
- **D4. Two actions, not four.** `listTimersAction` and `changeTimerAction({ change: 'pause' | 'resume' | 'cancel' })`. One zod check and one failure map serve the three RPCs. **[my call]**
- **D5. Times are formatted on the server.** `toTimerView` makes every time text, so the client renders strings only and a hydration cannot differ. Format: `YYYY-MM-DD HH:mm <zone>`. A schedule uses its own zone name (`2026-12-22 09:00 Europe/Berlin`). A follow-up uses `UTC`, as `timeOf` does. A zone that the Node ICU of the console does not know falls back to UTC, with a note. **[spec]** for the zone rule, **[my call]** for the format.
- **D6. "Past" for a paused follow-up** is the render time of the console server (`Date.now()` in `toTimerView`). The host decides with the database clock. A few seconds of drift only change the hint. **[my call]**
- **D7. After a change** the panel replaces the row with the timer of the answer. A cancelled row stays, with the status "Cancelled" and no action, until the next list read. A resume that answers `failed` shows the row as failed. **[my call]**
- **D8. After `timer-not-active` or `not-found`** the panel calls `listTimersAction` with the filter and the page token of the render, replaces the rows, and shows the notice (spec §6). A `bad-token` answer of that read shows the First page link. **[spec]** for the reload, **[my call]** for the token.
- **D9. Who gets buttons.** Every access except `unknown` (spec §5.3). No button for an archived agent (header flag), for `failed`, `done`, `cancelled` and an unknown status. **[spec]**
- **D10. Pause and Resume have no dialog. Cancel has one** ("Cancel the timer" / "Keep the timer"). **[spec]** for the dialog, **[my call]** for the button words.
- **D11. A write with no answer** after `PENDING_GUARD_MS` (20 s) or a thrown call is `unknown-result`, as in `memory-calls.ts` and `pending-guard.ts`. The notice offers "Load the list". **[my call]** (reuse).
- **D12. File split.** `timer-copy.ts` (all texts), `timer-model.ts` (pure: time lines, row actions, reducer), `timer-rows.tsx` (rows, no marker), `timer-panel.tsx` (`'use client'`), `timer-cancel.tsx` (dialog), `timer-calls.ts` (safe calls). Server side: `timer-state.ts` (types only), `timer-commands.ts`. **[my call]**
- **D13. Shared fake.** `CC/testing/fake-timers.ts` holds the timer rules for the app fake, the dev world and the e2e world, as `fake-memory.ts` does. **[my call]**
- **D14. Not in this PR:** a timer page per id, an edit or a create, an org-wide list (spec N2, N4), system timers (N3), a release.

## Review Focus

1. **A leaky host sends the note or the failure text to an admin, also in a change answer.** Test: `drops the note and the failure for an admin, also when the host sends them` (Task 2) and the leaky admin walk of `admin-privacy.spec.ts` (Task 6).
2. **A zone that the console does not know** (a failed timer with a bad zone) makes the render throw. Expected: UTC times and the fallback note. Test: `falls back to UTC for a zone that Intl does not know` (Task 2) and `shows a failed schedule with an unknown zone` (Task 3).
3. **A resume answers `failed`** (the schedule cannot be computed). Expected: the row shows Failed, the failure text for the owner, no button. Test: `a resume that answers failed shows the row as failed with no action` (Task 5).
4. **A status or kind that this console does not know** (a newer host). Expected: "Unknown status", no button, no throw. Test: `an unknown status has no action and no time line` (Task 3).
5. **An archive between the render and the click.** Expected: "This agent is archived. The timer did not change." and no other row changes. Test: `agent-archived after the render keeps the rows and says why` (Task 5).

---

### Task 1: The timer fake and the SDK exports

**Files:**
- Create: `CC/testing/fake-timers.ts`, `CC/tests/unit/fake-timers.test.ts`
- Modify: `CC/testing/fake-agents.ts` (four handler slots, four method names), `CC/testing/index.ts` (exports, and `TimerKind`, `TimerStatus`, `TimerListFilter` from `@paigasus/proto/agents`), `CC/testing/dev-world.ts` (`agents.timers` in `DEV_AGENTS_DESCRIPTOR`, two dev timers, four handlers), `CC/tests/unit/dev-agents-world.test.ts`
- Modify: `SDK/src/agents.ts` (export the values `TimerKind`, `TimerListFilter`, `TimerStatus` and the types `OperatorTimer`, `ListTimersResponse`)

**Interfaces (produces):**

```ts
// fake-timers.ts. Seconds are bigint, as the proto Timestamp.
export type FakeTimerSeed = {
  readonly timerId: string; readonly kind: 'follow-up' | 'schedule';
  readonly status?: 'active' | 'paused' | 'done' | 'cancelled' | 'failed';   // default active
  readonly createdAt: bigint; readonly scheduledAt: bigint;
  readonly nextFireAt?: bigint;           // default scheduledAt (a value after it is a back-off)
  readonly lastFiredAt?: bigint; readonly fireCount?: number; readonly fireAttempts?: number;
  readonly cron?: string; readonly tz?: string;          // a schedule only
  /** The next slots of a schedule, ascending. A resume takes the first slot after `now`. Empty: the resume fails. */
  readonly slots?: readonly bigint[];
  readonly note?: string; readonly failure?: string;
};
export type FakeTimers = {
  /** Newest first by (createdAt, timerId). `live` is active and paused. */
  list(filter: 'live' | 'failed'): MessageInitShape<typeof OperatorTimerSchema>[];
  /** Each throws the answer of the host: `not-found` (NotFound) or `timer-not-active` (FailedPrecondition). */
  pause(timerId: string): MessageInitShape<typeof OperatorTimerSchema>;
  resume(timerId: string): MessageInitShape<typeof OperatorTimerSchema>;
  cancel(timerId: string): MessageInitShape<typeof OperatorTimerSchema>;
  /** A fire as the scheduler makes it: a follow-up becomes done; a schedule moves to its next slot. */
  fire(timerId: string): void;
  setNow(seconds: bigint): void;
  /** A copy of the rows, for a test. */
  rows(): readonly FakeTimerSeed[];
};
export function createFakeTimers(seeds: readonly FakeTimerSeed[], now: bigint): FakeTimers;
/** The view of the host for one access: no note and no failure unless the access sees private fields. */
export function timerFor(timer: MessageInitShape<typeof OperatorTimerSchema>, access: InboxAccess, leaky?: boolean): MessageInitShape<typeof OperatorTimerSchema>;
// fake-agents.ts: FakeAgentsHandlers gets listTimers, pauseTimer, resumeTimer, cancelTimer (no handler: `forbidden`).
```

Rules (from spec §5.2): a resume of a follow-up keeps `scheduledAt` and sets `nextFireAt = scheduledAt`. A resume of a schedule keeps `nextFireAt` when it is after `now`; else it takes the first slot after `now` from `slots` and sets `scheduledAt` and `nextFireAt` to it; with no such slot the timer becomes `failed` with failure `the schedule cannot be computed`. A resume sets `fireAttempts = 0`. Messages carry no id, note or failure text. Access and archive checks stay in the caller, as with `fake-memory.ts`.

- [ ] **Step 1: Write the failing tests** in `fake-timers.test.ts`:
  - `pauses an active timer and refuses a second pause with timer-not-active`: code `FailedPrecondition`, ErrorInfo reason `timer-not-active`.
  - `resumes a schedule to the first fixed slot after now, and a missed slot does not fire`: seed `nextFireAt = 1797926400n`, `slots = [1797926400n, 1798012800n]`, `now = 1797940800n` → after pause and resume `nextFireAt === 1798012800n`, `scheduledAt === 1798012800n`, `fireAttempts === 0`.
  - `keeps the next slot of a schedule that is still in the future`.
  - `a resume of a schedule with no slot after now gives failed`.
  - `a resume of a past follow-up keeps its time`: `nextFireAt === scheduledAt`.
  - `cancels active and paused timers and refuses failed, done and cancelled`.
  - `an unknown id gives not-found`.
  - `lists newest first, live and failed apart`.
  - `timerFor drops the note and the failure for ADMIN, keeps them for OWNER and ADMIN_SERVICE_ACCOUNT, and keeps them with leaky`.
  - `dev-agents-world.test.ts`: the descriptor holds `agents.timers`; ListTimers of the dev inbox gives two timers; an admin gets no note.
- [ ] **Step 2: Run** `moon run paigasus-console-core-ts:test`. Expected: FAIL (module not found).
- [ ] **Step 3: Implement** the files above. No cron parser: the slots are data.
- [ ] **Step 4: Run** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck paigasus-sdk-ts:test paigasus-sdk-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `test(ts): add a stateful agent timer fake to the console testing package`.

### Task 2: The capability, the views and the zone time

**Files:**
- Modify: `AC/lib/capabilities.ts`, `AC/lib/agents.ts` (`AgentsMethod`), `AC/lib/time.ts`, `AC/lib/operator-view.ts`
- Create: `AC/tests/unit/time.test.ts`
- Modify: `AC/tests/unit/operator-view.test.ts`, `AC/tests/integration/capabilities.test.ts`, `AC/tests/integration/operator-support.tsx` (`TIMER_CAPABILITIES = [...MEMORY_CAPABILITIES, 'agents.timers']`)

**Interfaces (produces):**

```ts
// capabilities.ts
export const TIMERS_CAPABILITY = 'agents.timers';
export type AgentsCapabilities = { /* … */ readonly timers: boolean };
// agents.ts
export type AgentsMethod = /* … */ | 'ListTimers' | 'PauseTimer' | 'ResumeTimer' | 'CancelTimer';
// time.ts
export type ZonedTime = { readonly iso: string; readonly text: string; readonly zone: 'own' | 'utc' | 'utc-fallback' };
/** `tz` null: UTC. A zone that Intl refuses (RangeError): UTC text and `utc-fallback`. */
export function zonedTimeOf(value: { readonly seconds: bigint } | undefined, tz: string | null): ZonedTime | null;
// operator-view.ts (plain data, safe as client props)
export type TimerStatusName = 'active' | 'paused' | 'done' | 'cancelled' | 'failed' | 'unknown';
export type TimerKindName = 'follow-up' | 'schedule' | 'unknown';
export type TimerView = {
  readonly timerId: string; readonly kind: TimerKindName; readonly status: TimerStatusName;
  readonly cron: string | null; readonly tz: string | null;
  readonly createdAt: ZonedTime | null; readonly scheduledAt: ZonedTime | null;
  readonly nextFireAt: ZonedTime | null; readonly lastFiredAt: ZonedTime | null;
  readonly fireCount: number; readonly fireAttempts: number;
  /** A schedule whose zone Intl refused: every time text is UTC. */
  readonly zoneFallback: boolean;
  /** active and next_fire_at after scheduled_at. */
  readonly backOff: boolean;
  /** scheduled_at is at or before `nowMs`. */
  readonly duePast: boolean;
  readonly privateState: PrivateState;
  /** null unless privateState is 'visible'. */
  readonly note: string | null; readonly failure: string | null;
};
export type TimerListView = { readonly timers: readonly TimerView[]; readonly access: AccessView };
export function toTimerView(timer: OperatorTimer, access: InboxAccess, nowMs?: number): TimerView;  // nowMs default Date.now()
export function toTimerListView(message: ListTimersResponse, nowMs?: number): TimerListView;
```

Rules: a schedule formats its four times with `tz`; a follow-up with `null`. `fireCount` goes through `safeNumber`. An enum value outside the known set gives `unknown`.

- [ ] **Step 1: Write the failing tests.**
  - `time.test.ts`: `formats a winter time in the zone of the schedule` → `zonedTimeOf({ seconds: 1797926400n }, 'Europe/Berlin')` is `{ iso: '2026-12-22T08:00:00Z', text: '2026-12-22 09:00 Europe/Berlin', zone: 'own' }`. `formats a summer time with the DST offset` → `1782889200n` gives `'2026-07-01 09:00 Europe/Berlin'`. `uses UTC with no zone` → `'2026-12-22 08:00 UTC'`, `zone: 'utc'`. `falls back to UTC for a zone that Intl does not know` → `'Mars/Base'` gives the UTC text and `zone: 'utc-fallback'`. `gives null for an unset or out-of-range time`.
  - `operator-view.test.ts`: `drops the note and the failure for an admin, also when the host sends them` (ADMIN with `note: 'LEAKED-NOTE'`, `failure: 'LEAKED-FAILURE'` → both null, `privateState: 'owner-only'`). `keeps them for the owner and an admin of a service account`. `marks a back-off only for an active timer whose next fire is after its slot`. `marks a past due time against nowMs`. `an unknown status and kind give unknown`.
  - `capabilities.test.ts`: `timers` follows `agents.timers`; false when the host is not reachable.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.** `zonedTimeOf` builds the text from `Intl.DateTimeFormat('en-GB', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts`, then appends the zone name. Use `timeOf` for the range check.
- [ ] **Step 4: Run** `moon run agents-console-ts:test agents-console-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the timer views and the zone time to the agents console`.

### Task 3: The Timers tab with the list

**Files:**
- Create: `AC/app/_components/{timer-copy.ts,timer-model.ts,timer-rows.tsx}`, `AC/tests/unit/timer-model.test.ts`
- Modify: `AC/app/_components/inbox-tabs.tsx`, `INBOX/{load.ts,page.tsx}`, `AC/tests/integration/{host-fake.ts,inbox-page.test.tsx}`

**Interfaces (produces):**

```ts
// inbox-tabs.tsx
export type InboxTab = 'events' | 'runs' | 'approvals' | 'timers' | 'memory';
export type TimerFilter = 'live' | 'failed';
export function InboxTabs(props: { readonly path: string; readonly tab: InboxTab; readonly memory: boolean; readonly timers: boolean }): ReactElement;
export function TimerFilterNav(props: { readonly path: string; readonly filter: TimerFilter }): ReactElement;  // data-testid timer-filter, timers-live, timers-failed
// load.ts
export function timerFilterOf(raw: string | null): TimerFilter;
// TabContent gets: { tab: 'timers'; filter: TimerFilter; section: Section<TimerListView> }; InboxPage 'ok' gets `timers: boolean`.
// loadInbox input gets `timerFilter: TimerFilter`.
// timer-model.ts (pure, safe for the browser; imports view types with `import type`)
export type TimerAction = 'pause' | 'resume' | 'cancel';
export function rowActions(view: TimerView, ctx: { readonly archived: boolean; readonly access: AccessView }): readonly TimerAction[];
export function timeLines(view: TimerView): readonly string[];
// timer-rows.tsx (no marker: the server page and the client panel both render it)
export function TimerRows(props: { readonly timers: readonly TimerView[]; readonly actions?: (view: TimerView) => ReactNode }): ReactElement;
// host-fake.ts: HostData gets `timers?: readonly { inboxPrn: string; seed: FakeTimerSeed }[]`, `now?: bigint`; operatorHost gets the four handlers.
```

Rules:
- `loadInbox` sets `tab` to `events` when `input.tab === 'timers' && !caps.timers`, before any list call (as memory). It calls `ListTimers` with `filter: TimerListFilter.LIVE | FAILED`, `pageSize: PAGE_SIZE`, `pageToken`.
- `rowActions`: active → `['pause', 'cancel']`; paused → `['resume', 'cancel']`; every other status → `[]`; `archived` or `access.privateState === 'unknown'` → `[]`.
- `timeLines` (spec §6), each text from `TIMER_COPY`:
  - active, no back-off: `Next <nextFireAt>`.
  - active, back-off: `Slot <scheduledAt>. Retry at <nextFireAt>.`
  - paused follow-up: `Due <scheduledAt>`, and `It fires at once when you resume it.` when `duePast`.
  - paused schedule: `Paused. It fires at the first slot after a resume.`
  - failed: `Due <scheduledAt>` and `Tried <n> times`.
  - a schedule adds `Fired <n> times`; `zoneFallback` adds `The console does not know this zone. The times are in UTC.`
  - unknown status: no line.
- A row shows the kind (`Follow-up`, `Schedule`), the status word, the cron and zone of a schedule (`<Untrusted>`), the time lines, the note (`PrivateField`, label "Note") and the failure (`PrivateField`, label "Failure", only for `failed`). Each row: `data-testid="timer-row"`, `data-timer-id`, `data-status`.
- Above the rows, for an access that can act, the text `TIMER_COPY.whatPauseDoes` (spec §6, "What a pause does"):
  "A pause stops this timer. The agent can cancel a paused timer and make a new one. An archive cancels all timers of the agent, and the agent cannot undo it. If you remove the timer tools from the agent definition, the agent cannot make new timers. Its existing timers fire until you pause or cancel them, or until an archive."
- Empty: "This inbox has no live timers." / "This inbox has no failed timers." An archived agent shows "This agent is archived. Its timers cannot change." A failed list shows the section error, never an empty list. The pager keeps `{ tab: 'timers', timers: filter }`.

- [ ] **Step 1: Write the failing tests.**
  - `timer-model.test.ts`: one row per `rowActions` case above; one per `timeLines` case with the exact text, for example `timeLines(activeSchedule)` equals `['Next 2026-12-22 09:00 Europe/Berlin', 'Fired 14 times']`; `an unknown status has no action and no time line`.
  - `inbox-page.test.tsx`, `describe('the inbox page: the timers tab')`: `lists the live timers with ListTimers only` (`operatorMethods(env)` equals `['GetOperatedInbox', 'ListTimers']`, request filter LIVE, `aria-current` on `tab-timers`); `?timers=failed sends the failed filter`; `shows the note to the owner and "Only the owner can see this" to an admin, with no note in the HTML`; `hides the tab without agents.timers, and ?tab=timers shows events with no timer call`; `shows the tab order Events Runs Approvals Timers Memory`; `shows a failed schedule with an unknown zone` (UTC text and the fallback note); `renders a cron with <b> as text`; `shows the empty text`; `shows the section error for a failed ListTimers`; `shows the first page link for a refused token`; `shows the archived text for an archived agent`.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.** In this task the page renders `<TimerRows timers={…} />` with no `actions`.
- [ ] **Step 4: Run** `moon run agents-console-ts:test agents-console-ts:typecheck agents-console-ts:build ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): list the agent timers of an inbox in the agents console`.

### Task 4: The timer actions

**Files:**
- Create: `INBOX/{timer-state.ts,timer-commands.ts}`, `AC/tests/integration/timer-commands.test.ts`
- Modify: `INBOX/actions.ts`, `AC/tests/unit/actions-structure.test.ts` (`EXPECTED` gets `changeTimerAction`, `listTimersAction`), `AC/tests/unit/agent-host-calls.test.ts` (`HOST_METHODS` gets `listTimers`, `pauseTimer`, `resumeTimer`, `cancelTimer`)

**Interfaces (produces):**

```ts
// timer-state.ts: types only, no marker; view types with `import type`
export type TimerChange = 'pause' | 'resume' | 'cancel';
export type TimerFailure =
  | { readonly kind: 'not-active' } | { readonly kind: 'not-found' } | { readonly kind: 'archived' }
  | { readonly kind: 'forbidden' } | { readonly kind: 'relogin' }
  | { readonly kind: 'unavailable' | 'unknown-result'; readonly correlationId: string | null };
export type TimerChangeResult = { readonly kind: 'changed'; readonly change: TimerChange; readonly timer: TimerView } | TimerFailure;
export type TimerListResult = { readonly kind: 'ok'; readonly list: TimerListView; readonly nextPageToken: string } | { readonly kind: 'bad-token' } | TimerFailure;
// TimerFilter comes from inbox-tabs.tsx (Task 3) with `import type`.
export type TimerListInput = { readonly inboxPrn: string; readonly filter: TimerFilter; readonly pageToken: string };
export type TimerChangeInput = { readonly inboxPrn: string; readonly timerId: string; readonly change: TimerChange };
// timer-commands.ts ('server-only')
export async function listTimers(deps: { readonly operator: OperatorServiceClient }, input: unknown): Promise<TimerListResult>;
export async function changeTimer(deps: { readonly operator: OperatorServiceClient }, input: unknown): Promise<TimerChangeResult>;
// actions.ts
export async function listTimersAction(input: TimerListInput): Promise<TimerListResult>;
export async function changeTimerAction(input: TimerChangeInput): Promise<TimerChangeResult>;
```

Rules:
- Each action calls `agentClientsForAction()` first; `relogin` makes no call.
- zod: `inboxField` and a UUID `timerId` (lower-cased) from `commands.ts`; `filter` in `live | failed`; `pageToken` through `parsePageToken`; `change` in the three words. A bad shape makes no call and gives `forbidden`.
- The failure map: `TIMER_NOT_ACTIVE` → `not-active`; `AGENT_ARCHIVED` → `archived`; `NOT_FOUND` or gRPC `NotFound` → `not-found`; `FORBIDDEN` or presentation `forbidden` → `forbidden`; presentation `relogin` → `relogin`; `invalid-cursor` (list only) → `bad-token`; else `unknown-result` when `resultUnknown(error)` for a change, `unavailable` otherwise. A list never gives `unknown-result`.
- A change answer whose `timer` is absent or has another `timerId` gives `unavailable` with `correlationId: null`. The view uses the `access` of the answer.

- [ ] **Step 1: Write the failing tests** in `timer-commands.test.ts`, against `operatorHost` with seeded timers:
  - `pauses, resumes and cancels with the bearer of the session, one call each`: request `{ inboxPrn, timerId }`, result `changed` with the new status.
  - `a resume of a schedule gives the fixed next slot of the fake`.
  - One row per failure: `timer-not-active`, `agent-archived`, `not-found`, `forbidden`, `invalid-token`, `store-unavailable` (→ `unknown-result` for a change), `iam-unavailable` (→ `unavailable`), a lost transport `ConnectError(Code.Unavailable)` (→ `unknown-result`), `Unimplemented` (→ `unavailable`).
  - `the list never gives unknown-result`; `invalid-cursor gives bad-token`.
  - `drops the note of an admin answer of a leaky host` (`changed`, note null).
  - `gives unavailable for an answer with another timer id`.
  - `makes no call for a bad shape`: a timer id that is not a UUID, a change word `delete`, a filter `all`, an inbox PRN of junk.
  - `carries no host message, note or failure text in any result, and logs none` (capture stdout and stderr, as `memory-commands.test.ts` does).
  - `no session gives relogin and no call`.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `moon run agents-console-ts:test agents-console-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the timer actions of the agents console`.

### Task 5: Pause, resume and cancel in the page

**Files:**
- Create: `AC/app/_components/{timer-panel.tsx,timer-cancel.tsx,timer-calls.ts}`, `AC/tests/unit/timer-panel.test.tsx`
- Modify: `AC/app/_components/{timer-model.ts,timer-copy.ts}`, `INBOX/page.tsx` (`TIMER_ACTIONS`), `AC/tests/unit/timer-model.test.ts`. `client-action-imports.test.ts` scans every source, so it needs no change

**Interfaces (produces):**

```ts
// timer-calls.ts: as memory-calls.ts. A throw gives unknown-result (change) or unavailable (list).
export type TimerActions = { readonly list: typeof listTimersAction; readonly change: typeof changeTimerAction };
export function timerCalls(actions: TimerActions): { readonly listCall: (input: TimerListInput) => Promise<TimerListResult>; readonly changeCall: (input: TimerChangeInput) => Promise<TimerChangeResult> };
// timer-model.ts
export type TimerNotice =
  | { readonly kind: 'changed'; readonly change: TimerChange; readonly status: TimerStatusName }
  | { readonly kind: 'reloaded'; readonly cause: 'not-active' | 'not-found' }
  | { readonly kind: 'reload-failed' } | { readonly kind: 'bad-token' }
  | TimerFailure;
export type PanelState = { readonly timers: readonly TimerView[]; readonly busy: string | null; readonly seq: number; readonly notice: TimerNotice | null };
export type PanelEvent =
  | { readonly type: 'rendered'; readonly timers: readonly TimerView[] }
  | { readonly type: 'sent'; readonly timerId: string }
  | { readonly type: 'answered'; readonly seq: number; readonly result: TimerChangeResult }
  | { readonly type: 'elapsed'; readonly seq: number }
  | { readonly type: 'listed'; readonly cause: 'not-active' | 'not-found' | 'asked'; readonly result: TimerListResult };
export function panelReducer(state: PanelState, event: PanelEvent): PanelState;
/** `not-active` and `not-found` ask for a list read; `unknown-result` offers it. */
export function needsReload(result: TimerChangeResult): boolean;
// timer-panel.tsx ('use client')
export function TimerPanel(props: { readonly actions: TimerActions; readonly inboxPrn: string; readonly filter: TimerFilter; readonly pageToken: string; readonly initial: TimerListView; readonly archived: boolean; readonly returnTo: string; readonly firstPage: string }): ReactElement;
```

Rules:
- The page renders `TimerPanel` for an `ok` section. The panel renders `TimerRows` with the buttons of `rowActions`. All buttons are disabled before hydration (`useHydrated`) and while `busy` is not null.
- `sent` stores `busy` and a new `seq`. An `answered` or `elapsed` with an old `seq` is dropped. `changed` replaces the row by `timerId`. A late answer after `elapsed` still replaces the row.
- Notices (fixed texts in `TIMER_COPY`, shown in a live region that is always mounted, `data-testid="timer-notice"`):
  - changed: "The timer is paused." / "The timer is active again." / "The timer is cancelled." / for a resume that answers `failed`: "The schedule of this timer cannot be computed. The timer is failed now."
  - reloaded: "The timer could not change. The list shows its current state." (`not-active`); "The timer does not exist any more. The list shows the current timers." (`not-found`).
  - archived: "This agent is archived. The timer did not change." forbidden: "You may not change this timer." unavailable: "The agent host is not available. The timer did not change. Try again later." unknown-result: "The result is not known. Load the list to see the state of the timer." with the button "Load the list". relogin: "Your session ended. Sign in again, then try again." with `SignInAgain` (`newTab`). reload-failed: "The list could not be read again. Load the page again to see it." bad-token: the First page link.
- Cancel opens `TimerCancelDialog` (`@paigasus/ui` `Dialog`, as `memory-delete.tsx`): title "Cancel this timer?", body "A cancel is final. The timer does not fire again. You cannot undo it.", buttons "Cancel the timer" (`timer-cancel-confirm`) and "Keep the timer" (`timer-cancel-keep`). Only the confirm sends. Focus goes back to the row button.
- Button test ids: `timer-pause`, `timer-resume`, `timer-cancel`, `timer-reload`.

- [ ] **Step 1: Write the failing tests.**
  - `timer-model.test.ts`: `a change answer replaces only its row`; `a late answer of an old seq is dropped`; `elapsed gives unknown-result and the late answer still replaces the row`; `not-active and not-found ask for a reload, and the list replaces the rows with the notice`; `a resume that answers failed shows the row as failed with no action` (then `rowActions` gives `[]`); `agent-archived after the render keeps the rows and says why`; `a failed reload keeps the rows and gives reload-failed`.
  - `timer-panel.test.tsx` (static markup, `renderToStaticMarkup`, as `memory-panel.test.tsx`): an active row has Pause and Cancel, a paused row Resume and Cancel, a failed row none; buttons are disabled before hydration; an archived agent has no button; an admin has buttons and "Only the owner can see this"; a note with `<script>` renders as text; the dialog text of `TimerCancelDialogText`.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.** The page gets `const TIMER_ACTIONS = { list: listTimersAction, change: changeTimerAction } as const;`.
- [ ] **Step 4: Run** `moon run agents-console-ts:test agents-console-ts:typecheck agents-console-ts:build ts:lint ts:fmt`. Expected: PASS (`client-action-imports.test.ts` included).
- [ ] **Step 5: Commit** `feat(ts): pause, resume and cancel agent timers in the agents console`.

### Task 6: The browser tests

**Files:**
- Create: `AC/tests/e2e/timers.spec.ts`
- Modify: `AC/tests/e2e/support/{ops-world.ts,ops-page.ts,world.ts}`, `AC/tests/e2e/{admin-privacy,no-store,token-leak}.spec.ts`

**Interfaces (produces):**

```ts
// ops-world.ts
export const TIMER_SCHEDULE_ID = '0190a1f4-0000-7000-8000-00000000e001';  // active schedule, cron '0 9 * * 1-5', tz 'Europe/Berlin'
export const TIMER_FOLLOW_UP_ID = '0190a1f4-0000-7000-8000-00000000e002'; // paused follow-up, due 1798038000n (2026-12-23T15:00Z)
export const TIMER_FAILED_ID = '0190a1f4-0000-7000-8000-00000000e003';    // failed follow-up, 10 tries
export const TIMERS_NOW = 1797840000n;  // 2026-12-21T08:00Z, the start clock of the fake
// SECRETS gets `timerNote` (on the schedule) and `timerFailure` (on the failed timer), in the form of the other secrets.
// OpsOptions gets `timers?: readonly FakeTimerSeed[]`. Ops gets `readonly timers: FakeTimers` and `hold('timer')`.
// ops-page.ts
export const TIMERS_TAB_PATH = `${INBOX_A_PATH}?tab=timers`;
export const FAILED_TIMERS_PATH = `${INBOX_A_PATH}?tab=timers&timers=failed`;
export function timerChanges(harness: Harness): { method: string; timerId: string; authorization: string | null }[];
// world.ts: AGENTS_DESCRIPTOR gets 'agents.timers'.
```

The schedule seed: `scheduledAt = nextFireAt = 1797926400n` (2026-12-22 09:00 Berlin), `slots = [1797926400n, 1798012800n]`. The ops handlers check inbox access, then the archive, then call the fake; they strip by `timerFor(…, access, leaky)`.

- [ ] **Step 1: Write the tests.**
  - `timers.spec.ts`, **the done-when test** `the owner pauses a schedule, sees it paused, resumes it, and sees the next slot`: the row shows "Next 2026-12-22 09:00 Europe/Berlin". Pause → the row shows Paused and "Paused. It fires at the first slot after a resume." `ops.timers.setNow(1797940800n)` (the slot passed). Resume → the row shows Active and "Next 2026-12-23 09:00 Europe/Berlin". `timerChanges` equals one PauseTimer and one ResumeTimer, each with the bearer.
  - `a paused follow-up in the past says that it fires at once when resumed`.
  - `cancel asks first: Keep the timer sends nothing, Cancel the timer sends one CancelTimer`.
  - `a timer that fired after the render: the pause answers timer-not-active, the list reloads and says so` (the test seeds an active follow-up through `ops: { timers: [...] }`; `ops.timers.fire(id)` after the render; then a `ListTimers` call follows the PauseTimer, and the row is gone).
  - `the failed filter shows the failed timer with its tries and no button`.
  - `an archived agent shows no button`.
  - `an admin sees the timers with buttons, and "Only the owner can see this" for the note and the failure`.
  - `a pause with no answer after 20 seconds says that the result is not known, and Load the list reads it` (`hold('timer')`).
  - `the Timers tab is absent for a host without agents.timers, and ?tab=timers shows Events` (zero `ListTimers` calls).
  - `admin-privacy.spec.ts`: the walk clicks `tab-timers`, then `timers-failed`, and loads both paths as documents. The owner control then finds `timerNote` and `timerFailure` in HTML, inline Flight and Flight. The two admin walks find neither.
  - `no-store.spec.ts`: the Timers tab document and one `changeTimerAction` POST. `token-leak.spec.ts`: the walk includes the Timers tab.
- [ ] **Step 2: Prove that the tests can fail.** Change each item, see FAIL, put it back, and name each result in the report: `toTimerView` ignores the access with a leaky host; the panel sends CancelTimer with no dialog; the panel does not read the list after `timer-not-active`; `loadInbox` ignores `caps.timers`.
- [ ] **Step 3: Run** `moon run agents-console-ts:build --force`, then `moon run agents-console-ts:test agents-console-ts:test-e2e`. Expected: PASS.
- [ ] **Step 4: Commit** `test(ts): prove the Timers tab of the agents console in the browser`.

### Task 7: Documents, gates and the PR

**Files:**
- Modify: `AC/CHANGELOG.md` (`## [Unreleased]`, `### Added`: the Timers tab, the capability, what an admin sees, the archived rule, the reload after `timer-not-active`), `AC/README.md` (a section `## The Timers tab`, and the tab list and capability list at the top)
- Modify: `docs/ops/RUNBOOK-agent-host.md`: "Pause, resume or cancel an agent timer" says how to use the tab (open the inbox, tab "Timers", filter Live or Failed), and adds the line of spec §6 that the runbook lacks: "A definition edit that removes the timer tools stops only new timer calls. The existing timers keep their status and fire until an operator pauses or cancels them, or until an archive." "The agents console" says that the Timers tab needs `agents.timers`.
- Modify: `docs/ops/RUNBOOK-chart.md` §12 table row of `paigasus-agent-host` (line 993): a host with `agents.timers` for the Timers tab; without it, no Timers tab.
- Modify: `ts/CLAUDE.md` only if its agents-console section becomes wrong. Do not change the root `CLAUDE.md`.
- No change to `rs/` docs: PR 1 already says "before the console with the Timers tab is deployed".

- [ ] **Step 1: Write the documents** in Simplified Technical English.
- [ ] **Step 2: Run the gates.** `moon run ts:lint ts:fmt :typecheck`, `moon run agents-console-ts:test paigasus-console-core-ts:test paigasus-sdk-ts:test agents-console-ts:test-e2e`, then the full graph of the root `CLAUDE.md` (`moon ci … --base origin/main --include-relations`) with the bash rules of the root `CLAUDE.md`. `repo:next-public-free`, `repo:affected-smoke` and `repo:next-env-drift` must be in the record. Write down each result and each skip.
- [ ] **Step 3: Commit** `docs(repo): document the Timers tab of the agents console`.
- [ ] **Step 4 (controller): Review.** The whole-branch review, then the local CodeRabbit review (at most 2 passes), with their fixes.
- [ ] **Step 5 (controller): Open the PR.** Merge `origin/main` first if it moved (`chore(repo): merge main into the timers console branch`). Lint the commit range with commitlint. Title: `feat(ts): add the Timers tab to the agents console (SMA-963)`. The body has `Closes SMA-963`, the decisions D5 to D8, the test results with the mutation results of Task 6, and the line `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- [ ] **Step 6 (controller): Run the review loop** (at most 5 rounds). The merge and the console release are the decision of the user.
