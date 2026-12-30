# The agents-console tables on the DataTable layer (SMA-1136) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move the six tables of `ts/apps/agents-console` that use the `Table` primitives to `DataTable` in server mode.

**Architecture:** Each table file stays a server component with the same export name. It maps its input to plain view rows and renders `DataTable`. A new `'use client'` file for each table holds the definition and the view row type. The shared parts (`Time`, the run parts, the state badge) move to modules with no directive, so the server and the client can both import them.

**Tech Stack:** TypeScript, React 19, Next.js 16 App Router, `@paigasus/ui/data-table`, vitest (Node environment, no jsdom), Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-30-sma-1136-agents-console-data-table-design.md`. A section number below means a section of the spec.

## Global Constraints

- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1136-agents-data-table`. The plan calls it `$W`.
- Only `ts/apps/agents-console/**` and `docs/**` change. No file in `ts/packages` changes.
- No dependency is added, and `ts/pnpm-lock.yaml` does not change.
- Every source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- React code is functional style. No class components.
- All six tables use `mode={{ kind: 'server', pager }}`. No column sets `sort`, `filter` or `group`.
- Each test id stays on the `<table>` element, through the `data-testid` prop of `DataTable`.
- The client definition files import no Server Action and no `server-only` module. They import only types from such a module, with a full `import type { … }` statement. `import { type A }` is not safe. All files in `lib/` import `server-only`.
- A definition uses `Link` from `@paigasus/ui`, as the tables do today, with the full `/agents/…` path. Do not use `ZoneLink`: the tests compare the hrefs.
- View rows have exactly the fields of spec section 2. Write each field by name. Do not spread an input object. The run table is the exception: it passes `RunView` unchanged.
- Each column keeps its header text, its cell content and its cell class names.
- Relative imports have no file extension. The import paths of the plan are relative to the file that has the import.
- User-facing text and comments are in ASD-STE100 Simplified Technical English: short sentences, active voice, no idiom.
- Commits: conventional, scope `ts`, for example `refactor(ts): …`. Body lines have at most 100 characters. Add the attribution line of your session. No `--no-verify`, no amend, no change of the git author. Do not push.
- Install no host software. Do not run `git stash`. Do not restore a file with `git checkout --`. Do not read a `.env*` file.
- Before any `moon` or `pnpm` command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- `pnpm` with `--filter` and `test` runs nothing here and exits 0. Use the commands of the tasks.
- The full check of a task, from `$W`: `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0. If `ts:fmt` fails, run `pnpm -C ts exec prettier --write <your files>` with paths relative to `ts/`, and check again.
- Except for the test changes that a task names, all tests of the app pass with no change. If a different test fails, find the cause. Do not change that test.

## Review Focus

1. **A page after the end of a list.** The user opens an old link with a page token, and the page has no rows. They expect "No more rows." and a "First page" link, not "This organization has no agents.". Tests in Task 2 and Task 7.
2. **A first page with no rows and a next page.** The loader dropped all rows, for example rows of a different organization. The user expects the empty text and also a "Next" link. Test in Task 5.
3. **Two dead events on one page.** Each Replay button must act on the event of its own row, with the `screened` value of that row. Test in Task 7.
4. **A time that the host did not give.** The first cell of an event then has the link text "Event", so the link has a name. The time cell of an agent, an inbox or a run is empty, with no dash and no error. Tests in Tasks 2, 4, 6 and 7.
5. **A label, a name, a type or a source with a right-to-left control character.** The text stays in a `<bdi>` and does not change the order of the text around it. Tests in Tasks 3, 5 and 7. An agent name has a test today.

## File Structure

All paths are below `ts/apps/agents-console/`.

```
app/_components/
  time.tsx                               new: Time
  run-parts.tsx                          new: tokensText, RunFacts, RunPrivateFields, two notes
  external-agent-state.tsx               new: ExternalAgentState, UNKNOWN_FRAMEWORK
  list-pager.tsx                         + tablePager
  agent-table.tsx                        server component, changed
  agent-table-definition.tsx             new: agentsTable, AgentTableRow
  external-agent-table.tsx               server component, changed
  external-agent-table-definition.tsx    new: externalAgentsTable, ExternalAgentTableRow
  inbox-table.tsx                        server component, changed
  inbox-table-definition.tsx             new: inboxesTable, InboxTableRow
  attention-table.tsx                    server component, changed
  attention-table-definition.tsx         new: attentionTable, AttentionTableRow
  run-table.tsx                          server component, changed
  run-table-definition.tsx               new: runsTable (row type RunView)
  event-table.tsx                        server component, changed
  event-table-definition.tsx             new: eventsTable, EventTableRow, EventTableContext, replayCell
tests/support/elements.ts                new: elementsNamed, dataTableProps
tests/unit/list-pager.test.tsx           new
tests/unit/console-tables.test.tsx       new: rows, columns, names and test ids of the six tables
tests/e2e/tables.spec.ts                 new: hydration of the agents page and the inbox page
```

The mapping of each view row is in its table file. No `lib` file changes.

---

### Task 1: The shared parts and the pager function

**Files:**
- Create: `ts/apps/agents-console/app/_components/{time,run-parts,external-agent-state}.tsx`, `ts/apps/agents-console/tests/support/elements.ts`, `ts/apps/agents-console/tests/unit/list-pager.test.tsx`
- Modify, in `ts/apps/agents-console/app/_components/`: `event-table.tsx:14-16`, `run-table.tsx:10-79`, `external-agent-table.tsx:12-18`, `list-pager.tsx`, `pending-approvals.tsx:14`, `external-agent-details.tsx:10`
- Modify: `ts/apps/agents-console/app/(console)/orgs/[org]/inboxes/[inbox]/events/[event]/page.tsx:21,26`
- Test: `ts/apps/agents-console/tests/unit/client-action-imports.test.ts`, `ts/apps/agents-console/tests/integration/operator-controls.test.tsx:41-52`

**Interfaces:**
- Produces, `time.tsx`: `Time({ value }: { readonly value: TimeView }): ReactElement`
- Produces, `run-parts.tsx`: `RUN_OUTPUT_CUT_NOTE`, `RUN_ERROR_CUT_NOTE`, `tokensText(run: RunView): string`, `RunFacts({ run })`, `RunPrivateFields({ run })`
- Produces, `external-agent-state.tsx`: `UNKNOWN_FRAMEWORK`, `ExternalAgentState({ agent }: { readonly agent: Pick<ExternalAgentRow, 'enabled' | 'archived'> })`
- Produces, `list-pager.tsx`: `type ListLinks = { readonly label: string; readonly firstHref: string | null; readonly nextHref: string | null }`, `tablePager(links: ListLinks): PagerProps | null`, and `listPager(links: ListLinks): ReactElement | undefined` as today
- Produces, `tests/support/elements.ts`: `elementsNamed(node: ReactNode, name: string, out?): ReactElement<Record<string, unknown>>[]` and `dataTableProps(node: ReactNode): DataTableTestProps`
- Produces, `client-action-imports.test.ts`: `appModules(): Map<string, Module>` and `reachedModules(modules: ReadonlyMap<string, Module>, starts: readonly string[], resolveImport: (from: string, specifier: string) => string | null): Set<string>`

- [ ] **Step 1: Write the failing test `tests/unit/list-pager.test.tsx`.**

```tsx
describe('tablePager', () => {
  it('gives the pager of a table: the first page, the next page, and no prefetch', () => {
    expect(tablePager({ label: 'Agents pages', firstHref: '/a', nextHref: '/b' })).toStrictEqual({ label: 'Agents pages', previousHref: '/a', previousLabel: 'First page', nextHref: '/b', prefetch: false });
  });
  it('gives null when there is nothing to link', () => {
    expect(tablePager({ label: 'x', firstHref: null, nextHref: null })).toBeNull();
    expect(listPager({ label: 'x', firstHref: null, nextHref: null })).toBeUndefined();
  });
  it('listPager renders the same links', () => {
    const html = renderToStaticMarkup(listPager({ label: 'Approvals pages', firstHref: '/a', nextHref: null }));
    expect(html).toContain('aria-label="Approvals pages"');
    expect(html).toContain('First page');
    expect(html).not.toContain('Next');
  });
});
```

- [ ] **Step 2: Write the failing guard in `client-action-imports.test.ts`.** Move the walk of `clientActionImports` into `reachedModules`, and call it there. Move the loop that fills `modules` in the first test into `appModules()`. The result of the existing tests does not change. Add, in the first `describe`:

```ts
it.each(['time.tsx', 'run-parts.tsx', 'external-agent-state.tsx'])('the shared part %s is a plain module, and it reaches no action and no server-only module', (name) => {
  const modules = appModules();
  const file = path.join(APP_ROOT, 'app/_components', name);
  expect(modules.get(file)?.client).toBe(false);
  const reached = [...reachedModules(modules, [file], resolve)].map((entry) => modules.get(entry));
  expect(reached.some((module) => module?.server === true)).toBe(false);
  expect(reached.some((module) => module?.valueImports.includes('server-only') === true)).toBe(false);
});
```

- [ ] **Step 3: See the failures.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/list-pager.test.tsx tests/unit/client-action-imports.test.ts`. Expected: FAIL, `tablePager` is not a function, and the three parts are absent. The test "no chunk of the build …" also fails when the app has no build. That is not a finding here.
- [ ] **Step 4: Move `Time` first.** Move it from `event-table.tsx` to `time.tsx` with no change of its body. Change the four importers: `event-table.tsx`, `run-table.tsx`, `pending-approvals.tsx`, and the event page.
- [ ] **Step 5: Move the other parts.** Move lines 13 to 79 of `run-table.tsx` to `run-parts.tsx`. Move lines 12 to 18 of `external-agent-table.tsx` to `external-agent-state.tsx`. Change the importers: the two table files, the event page (`RunFacts`, `RunPrivateFields`) and `external-agent-details.tsx`. Leave no re-export in an old file. The new files have no `'use client'` and no import from `lib/` other than `import type`. Move the header comments to the parts that they describe.
- [ ] **Step 6: Write `tablePager`.** Give `listPager` its value: `undefined` for `null`, or else `<Pager {...pager} />`.
- [ ] **Step 7: Write `tests/support/elements.ts`.** Move `elementsNamed` from `operator-controls.test.tsx:41-52` with no change, and import it there. Add:

```ts
export type DataTableTestProps = {
  readonly rows: readonly unknown[];
  readonly label: string;
  readonly mode: unknown;
  readonly empty: unknown;
  readonly context?: Readonly<Record<string, unknown>>;
  readonly 'data-testid': string;
};

/** The props of the one DataTable in `node`. They are the values that go to the browser. */
export function dataTableProps(node: ReactNode): DataTableTestProps {
  const found = elementsNamed(node, 'DataTable');
  if (found.length !== 1) throw new Error(`expected one DataTable, found ${String(found.length)}`);
  return found[0]?.props as unknown as DataTableTestProps;
}
```

- [ ] **Step 8: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 9: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the shared table parts of the agents console to plain modules"` (plus the attribution line).

---

### Task 2: The agent table

**Files:**
- Create: `ts/apps/agents-console/app/_components/agent-table-definition.tsx`, `ts/apps/agents-console/tests/unit/console-tables.test.tsx`
- Modify: `ts/apps/agents-console/app/_components/agent-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/agents/page.tsx:20,25,94,100-104`
- Test: `ts/apps/agents-console/tests/integration/agents-page.test.tsx`

**Interfaces:**
- Consumes: `tablePager({ label, firstHref, nextHref }): PagerProps | null` from `app/_components/list-pager`. `elementsNamed(node, name)` and `dataTableProps(node)` from `tests/support/elements`. `dataTableProps` gives `rows`, `label`, `mode`, `empty`, `context` and `data-testid` of the one `DataTable`.
- Produces: `AgentTable({ orgId, agents, pager }: { readonly orgId: string; readonly agents: readonly Agent[]; readonly pager?: PagerProps | null }): ReactElement`, with the default `pager = null`.
- Produces: `agentsTable` and

```ts
export type AgentTableRow = {
  readonly prn: string;
  /** `null`: the PRN is not an agent PRN, so the name has no link. */
  readonly href: string | null;
  readonly name: string;
  readonly model: string;
  readonly version: string;
  readonly archived: boolean;
  /** ISO text. `null`: the host gave no time. */
  readonly updated: string | null;
};
```

- Produces, `console-tables.test.tsx`: the constants `ORG = '0190a100-0000-7000-8000-00000000000a'`, `T = { seconds: 1_700_000_000n, nanos: 0 }`, `ISO = '2023-11-14T22:13:20Z'`, `RTL = 'safe\u202Egnp'`, `PAGER: PagerProps` (all five values of `tablePager`), and `headers(html: string): string[]`, which gives the text of each `<th>`. Tasks 3 to 7 add one `describe` each.

- [ ] **Step 1: Write the failing unit tests.** `AGENT` is `'0190a100-0000-7000-8000-0000000000a1'`. `agentPrn` comes from `lib/agent-prn`. The inputs are plain objects with `as unknown as Agent`. `linked` has `agentPrn(ORG, AGENT)`, the name `support`, the model `claude-sonnet-5-5`, `version: 4n`, `updateTime: T`, and also `instructions`, `tools` and `egressDomains`. `plain` has the PRN `prn:pgs:agents::o:agent/a`, the name `billing`, the same model, `version: 0n`, `archiveTime: T` and no `updateTime`.

```tsx
describe('AgentTable', () => {
  it('sends exactly the fields of the view row', () => {
    expect(dataTableProps(AgentTable({ orgId: ORG, agents: [linked, plain] })).rows).toStrictEqual([
      { prn: agentPrn(ORG, AGENT), href: `/agents/orgs/${ORG}/agents/${AGENT}`, name: 'support', model: 'claude-sonnet-5-5', version: '4', archived: false, updated: ISO },
      { prn: 'prn:pgs:agents::o:agent/a', href: null, name: 'billing', model: 'claude-sonnet-5-5', version: '0', archived: true, updated: null },
    ]);
  });
  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<AgentTable orgId={ORG} agents={[linked, plain]} />);
    expect(html).toMatch(/<table [^>]*data-testid="agent-table"[^>]*aria-label="Agents"/);
    expect(headers(html)).toEqual(['Name', 'Model', 'Version', 'Updated']);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT}"><bdi>support</bdi></a>`);
    expect(html.match(/<a /g)).toHaveLength(1);
    expect(html.match(/Archived/g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });
  it('passes the pager and the empty text, and has no pager by default', () => {
    const props = dataTableProps(AgentTable({ orgId: ORG, agents: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'This organization has no agents.', headingLevel: 3 });
    expect(dataTableProps(AgentTable({ orgId: ORG, agents: [] })).mode).toStrictEqual({ kind: 'server', pager: null });
  });
});
```

- [ ] **Step 2: Write the failing page tests in `agents-page.test.tsx`.** Import `flightOf` from `./operator-support` and `elementsNamed` from `../support/elements`. The page test reads the output of `AgentTable`, because `flightOf` also records the props of a server component, which the browser never gets.

```tsx
it('says that there are no more rows on a page after the end of the list, and links the first page', async () => {
  env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
  const html = await renderPage(ORG, { pageToken: 'xyz' });
  expect(html).toContain('No more rows.');
  expect(html).toContain('First page');
  expect(html).not.toContain('This organization has no agents.');
});

it('sends no instructions, no tool and no egress domain of an agent to the browser', async () => {
  const markers = ['MARKER-INSTRUCTIONS-4711', 'MARKER-TOOL-4711', 'marker-egress-4711.example'] as const;
  env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1, { instructions: markers[0], tools: [markers[1]], egressDomains: [markers[2]] })] }) });
  const page = await AgentListPage({ params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve({}) });
  const [table] = elementsNamed(page, 'AgentTable');
  // Control: the server component has the markers, so an absent marker below is a result of the view row.
  const input = JSON.stringify(table?.props['agents'], (_key, value: unknown) => (typeof value === 'bigint' ? String(value) : value));
  const { AgentTable } = await import('../../app/_components/agent-table');
  const flight = await flightOf(AgentTable(table?.props as never));
  const html = await renderPage();
  expect(flight.text).toContain('support');
  expect(flight.protoMessages).toBe(0);
  for (const marker of markers) {
    expect(input).toContain(marker);
    expect(flight.text).not.toContain(marker);
    expect(html).not.toContain(marker);
  }
});
```

- [ ] **Step 3: See the failures.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/integration/agents-page.test.tsx`. Expected: FAIL with `expected one DataTable, found 0`, and with no "No more rows." text.
- [ ] **Step 4: Write `agent-table-definition.tsx`.** Line 1 is the SPDX line. Then a short comment and `'use client'`. `export const agentsTable = defineDataTable<AgentTableRow>({ rowId: (row) => row.prn, … })`, from `@paigasus/ui/data-table`. The columns are accessors:

| Key | Header | Cell | `cellProps` class |
|---|---|---|---|
| `name` | Name | `<Untrusted>` name, in a `Link` with `prefetch={false}` when `href` is not `null`; then the "Archived" badge | `min-w-40 wrap-anywhere` |
| `model` | Model | the default | `min-w-32 wrap-anywhere` |
| `version` | Version | the default | none |
| `updated` | Updated | `<DateTime value={…} fallback="" />` | none |

  Copy the JSX of the cells from `agent-table.tsx:29-49`, with the comment on prefetch.
- [ ] **Step 5: Change `agent-table.tsx`.** Map each agent to an `AgentTableRow`: `uuidOfPrn` gives the id of the href, `String(agent.version)` the version, `agent.archiveTime !== undefined` the flag, and `timeOf(agent.updateTime)` the time. Render `<DataTable table={agentsTable} rows={rows} label="Agents" mode={{ kind: 'server', pager }} empty={{ title: 'This organization has no agents.', headingLevel: 3 }} data-testid="agent-table" />`.
- [ ] **Step 6: Change the agents page.** Remove the `footer` of the card `agents-section` and its `EmptyState` branch. Give `AgentTable` `pager={tablePager({ label: 'Agents pages', … })}` with the two hrefs of today. The external section does not change in this task.
- [ ] **Step 7: See the tests pass.** Run the command of Step 3. Expected: PASS.
- [ ] **Step 8: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0. `tests/unit/agent-definition.test.tsx` passes with no change.
- [ ] **Step 9: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the agent table to the data table layer"`.

---

### Task 3: The external agent table

**Files:**
- Create: `ts/apps/agents-console/app/_components/external-agent-table-definition.tsx`
- Modify: `ts/apps/agents-console/app/_components/external-agent-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/agents/page.tsx` (the card `external-agents-section`)
- Test: `ts/apps/agents-console/tests/unit/console-tables.test.tsx`

**Interfaces:**
- Consumes: `tablePager({ label, firstHref, nextHref }): PagerProps | null` from `./list-pager`. `ExternalAgentState({ agent })` and `UNKNOWN_FRAMEWORK` from `./external-agent-state`. `dataTableProps(node)` from `tests/support/elements`. In the test file: `ORG`, `RTL`, `PAGER`, `headers(html)`.
- Produces: `ExternalAgentTable({ orgId, agents, pager = null }: { readonly orgId: string; readonly agents: readonly ExternalAgentRow[]; readonly pager?: PagerProps | null })`, `externalAgentsTable`, and `ExternalAgentTableRow` with exactly `id`, `label`, `origin: string | null`, `protocol`, `enabled: boolean`, `archived: boolean`, `health` and `href: string` (all others `string`, all `readonly`).

- [ ] **Step 1: Write the failing tests.** `EXTERNAL: ExternalAgentRow` is `{ id: '0190a100-0000-7000-8000-0000000000b1', label: RTL, origin: 'https://agent.example.com:8443', protocol: 'AG-UI', enabled: true, archived: false, health: 'Not checked' }`.

```tsx
describe('ExternalAgentTable', () => {
  const wide = { ...EXTERNAL, address: { url: 'https://agent.example.com:8443/private-name/run', healthPath: '/ping' } };
  const unknown = { ...EXTERNAL, id: '0190a100-0000-7000-8000-0000000000b2', label: 'old', origin: null, enabled: false, archived: true };

  it('sends exactly the fields of the view row, also when the input has more fields', () => {
    expect(dataTableProps(ExternalAgentTable({ orgId: ORG, agents: [wide, unknown] })).rows).toStrictEqual([
      { ...EXTERNAL, href: `/agents/orgs/${ORG}/agents/external/${EXTERNAL.id}` },
      { ...unknown, href: `/agents/orgs/${ORG}/agents/external/${unknown.id}` },
    ]);
  });
  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<ExternalAgentTable orgId={ORG} agents={[EXTERNAL, unknown]} />);
    expect(html).toMatch(/<table [^>]*data-testid="external-agent-table"[^>]*aria-label="External agents"/);
    expect(headers(html)).toEqual(['Label', 'URL', 'Protocol', 'State', 'Framework', 'Health']);
    expect(html).toContain(`<bdi>${RTL}</bdi></a>`);
    expect(html).toContain('>Unknown</td>');
    expect(html).toContain('Enabled');
    expect(html).toContain('Archived');
    expect(html).not.toContain('Disabled');
    expect(html.match(/>unknown</g)).toHaveLength(2);
    expect(html).not.toContain('href="http');
  });
  it('passes the pager and the empty text', () => {
    const props = dataTableProps(ExternalAgentTable({ orgId: ORG, agents: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'This organization has no external agents.', headingLevel: 3 });
  });
});
```

- [ ] **Step 2: See the failure.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx`. Expected: FAIL with `expected one DataTable, found 0`.
- [ ] **Step 3: Write `external-agent-table-definition.tsx`** (SPDX line, comment, `'use client'`). `rowId` is `row.id`. Columns: accessor `label` "Label" (`Link` with `prefetch={false}` and `<Untrusted>`, class `min-w-40 wrap-anywhere`), accessor `origin` "URL" (`Unknown` or `<Untrusted>`, class `min-w-40 wrap-anywhere`), accessor `protocol` "Protocol", display `state` "State" (`<ExternalAgentState agent={row.original} />`), display `framework` "Framework" (`UNKNOWN_FRAMEWORK`), accessor `health` "Health". Keep the comment on prefetch.
- [ ] **Step 4: Change `external-agent-table.tsx`.** Write the eight fields by name, with `externalAgentPath(orgId, agent.id)` as the href. `label="External agents"`, `data-testid="external-agent-table"`, and the `empty` value of the test.
- [ ] **Step 5: Change the agents page.** Remove the `footer` and the `EmptyState` branch of the card. Pass `pager={tablePager({ label: 'External agents pages', … })}` with the two hrefs of today. Remove the imports of `EmptyState` and `listPager`, which the page does not use now.
- [ ] **Step 6: See the tests pass.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/integration/external-agents.test.tsx tests/integration/agents-page.test.tsx`. Expected: PASS. `external-agents.test.tsx` has no change.
- [ ] **Step 7: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 8: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the external agent table to the data table layer"`.

---

### Task 4: The inbox table of an agent

**Files:**
- Create: `ts/apps/agents-console/app/_components/inbox-table-definition.tsx`
- Modify: `ts/apps/agents-console/app/_components/inbox-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/agents/[agent]/page.tsx:16,22,85-102`
- Test: `ts/apps/agents-console/tests/unit/console-tables.test.tsx`

**Interfaces:**
- Consumes: `tablePager({ label, firstHref, nextHref }): PagerProps | null` from `./list-pager`. `dataTableProps(node)` from `tests/support/elements`. In the test file: `ORG`, `T`, `ISO`, `PAGER`, `headers(html)`.
- Produces: `InboxTable({ inboxes, linkOrgId, openable, pager = null })`. The first three props and the default of `openable` do not change. `pager` is `readonly pager?: PagerProps | null`.
- Produces: `inboxesTable` and `InboxTableRow = { readonly inboxPrn: string; readonly principalPrn: string; readonly href: string | null; readonly created: string | null }`.

- [ ] **Step 1: Write the failing tests.** `inboxPrn(org, id)` comes from `lib/inbox-prn`. `inbox(prn, principalPrn, createTime?)` makes a plain object with also `agentPrn: 'prn:agent'`, `as unknown as Inbox`.

```tsx
describe('InboxTable', () => {
  const [OWN, FOREIGN] = ['0190a1e0-0000-7000-8000-000000000001', '0190a1e0-0000-7000-8000-000000000002'];
  const own = inbox(inboxPrn(ORG, OWN), 'prn:own', T);
  const foreign = inbox(inboxPrn(ORG, FOREIGN), 'prn:foreign');
  const otherOrg = inbox(inboxPrn('0190a100-0000-7000-8000-00000000000b', OWN), 'prn:other', T);

  it('sends exactly the fields of the view row, and links only an inbox that the caller may open', () => {
    const openable = { all: false, prns: [own.inboxPrn] };
    expect(dataTableProps(InboxTable({ inboxes: [own, foreign], linkOrgId: ORG, openable })).rows).toStrictEqual([
      { inboxPrn: own.inboxPrn, principalPrn: 'prn:own', href: `/agents/orgs/${ORG}/inboxes/${OWN}`, created: ISO },
      { inboxPrn: foreign.inboxPrn, principalPrn: 'prn:foreign', href: null, created: null },
    ]);
  });
  it('links no inbox of a different organization, no text that is not a PRN, and nothing on a host with no operations', () => {
    const all = { all: true, prns: [] };
    const hrefs = (node: ReactElement): unknown[] => dataTableProps(node).rows.map((row) => (row as InboxTableRow).href);
    expect(hrefs(InboxTable({ inboxes: [otherOrg, inbox('junk', 'p')], linkOrgId: ORG, openable: all }))).toEqual([null, null]);
    expect(hrefs(InboxTable({ inboxes: [own], openable: all }))).toEqual([null]);
  });
  it('has its name, its test id, its columns and its texts', () => {
    const html = renderToStaticMarkup(<InboxTable inboxes={[own, foreign]} linkOrgId={ORG} openable={{ all: true, prns: [] }} />);
    expect(html).toMatch(/<table [^>]*data-testid="inbox-table"[^>]*aria-label="Inboxes"/);
    expect(headers(html)).toEqual(['Principal', 'Created']);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/inboxes/${OWN}">prn:own</a>`);
    expect(html.match(/<time /g)).toHaveLength(1);
    expect(html).not.toContain('—');
    const props = dataTableProps(InboxTable({ inboxes: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'This agent has no inboxes.', headingLevel: 3 });
  });
});
```

- [ ] **Step 2: See the failure.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx`. Expected: FAIL with `expected one DataTable, found 0`.
- [ ] **Step 3: Write `inbox-table-definition.tsx`** (SPDX line, comment, `'use client'`). `rowId` is `row.inboxPrn`. Columns: accessor `principalPrn` "Principal" (the text, in a `Link` with `prefetch={false}` when `href` is not `null`, class `break-all`), accessor `created` "Created" (`<DateTime value={…} fallback="" />`).
- [ ] **Step 4: Change `inbox-table.tsx`.** Keep the link rule of lines 35 and 39 and its comment. It gives `href`, with `ref.inboxId.toLowerCase()`. `created` is `timeOf(inbox.createTime)`. `label="Inboxes"`, `data-testid="inbox-table"`, and the `empty` value of the test.
- [ ] **Step 5: Change the agent page.** Remove the `footer` and the inner `EmptyState` branch of the card `agent-inboxes`. For `inboxes.ok`, render only `InboxTable`, with `pager={tablePager({ label: 'Inboxes pages', … })}` and the two hrefs of today. Remove the unused imports `EmptyState` and `listPager`.
- [ ] **Step 6: See the tests pass.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/unit/agent-definition.test.tsx tests/integration/agent-detail-page.test.tsx`. Expected: PASS, with no change of the last two files.
- [ ] **Step 7: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 8: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the inbox table of an agent to the data table layer"`.

---

### Task 5: The attention table

**Files:**
- Create: `ts/apps/agents-console/app/_components/attention-table-definition.tsx`
- Modify: `ts/apps/agents-console/app/_components/attention-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/page.tsx:22,79-83`, `ts/apps/agents-console/app/(console)/orgs/[org]/inboxes/page.tsx:13,18,61-71`
- Test: `ts/apps/agents-console/tests/unit/console-tables.test.tsx`, `ts/apps/agents-console/tests/integration/inbox-list-page.test.tsx:89,108`, `ts/apps/agents-console/tests/integration/org-page.test.tsx:163`

**Interfaces:**
- Consumes: `tablePager({ label, firstHref, nextHref }): PagerProps | null` from `./list-pager`. `dataTableProps(node)` from `tests/support/elements`. In the test file: `ORG`, `RTL`, `PAGER`, `headers(html)`.
- Produces: `AttentionTable({ orgId, rows, labels, label, emptyTitle, pager = null })`. `label: string` replaces `caption` and is necessary. `emptyTitle: string` is necessary. `rows: readonly AttentionRow[]` and `labels: ReadonlyMap<string, string>` do not change. `pager` is `readonly pager?: PagerProps | null`.
- Produces: `attentionTable` and `AttentionTableRow` with exactly `inboxId`, `agentName`, `agentArchived: boolean`, `principalLabel`, `access`, `deadEvents`, `openApprovals`, `href`, `deadEventsHref`, `openApprovalsHref` (all others `string`, all `readonly`).

- [ ] **Step 1: Write the failing unit tests.** `ROW: AttentionRow` is `{ inboxId: '0190a1e0-0000-7000-8000-0000000000b1', agentName: RTL, agentArchived: true, principalPrn: 'prn:p1', access: 'Owner', deadEvents: '2', openApprovals: '0' }`. `path` is `` `/agents/orgs/${ORG}/inboxes/${ROW.inboxId}` ``.

```tsx
describe('AttentionTable', () => {
  const NAMES = { label: 'Inboxes that need attention', emptyTitle: 'No inbox needs attention.' };

  it('sends exactly the fields of the view row, with the label of the principal and no PRN', () => {
    const rowsWith = (labels: ReadonlyMap<string, string>): readonly unknown[] => dataTableProps(AttentionTable({ orgId: ORG, rows: [ROW], labels, ...NAMES })).rows;
    expect(rowsWith(new Map([['prn:p1', 'owner@example.test']]))).toStrictEqual([
      { inboxId: ROW.inboxId, agentName: RTL, agentArchived: true, principalLabel: 'owner@example.test', access: 'Owner', deadEvents: '2', openApprovals: '0', href: path, deadEventsHref: `${path}?tab=events&status=dead`, openApprovalsHref: `${path}?tab=approvals` },
    ]);
    // With no label, the text is the PRN.
    expect(rowsWith(new Map())).toMatchObject([{ principalLabel: 'prn:p1' }]);
  });
  it('has its name, its test id, its columns and its links', () => {
    const html = renderToStaticMarkup(<AttentionTable orgId={ORG} rows={[ROW]} labels={new Map()} {...NAMES} />);
    expect(html).toMatch(/<table [^>]*data-testid="attention-table"[^>]*aria-label="Inboxes that need attention"/);
    expect(headers(html)).toEqual(['Agent', 'Principal', 'Your access', 'Dead events', 'Open approvals']);
    expect(html).toContain(`<a href="${path}"><bdi>${RTL}</bdi></a>`);
    expect(html).toContain(`<a href="${path}?tab=events&amp;status=dead">2</a>`);
    expect(html).toContain(`<a href="${path}?tab=approvals">0</a>`);
    expect(html).toContain('Archived');
  });
  it('passes the pager and the empty text, and has no pager by default', () => {
    const props = dataTableProps(AttentionTable({ orgId: ORG, rows: [], labels: new Map(), ...NAMES, pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'No inbox needs attention.', headingLevel: 3 });
    expect(dataTableProps(AttentionTable({ orgId: ORG, rows: [], labels: new Map(), ...NAMES })).mode).toStrictEqual({ kind: 'server', pager: null });
  });
});
```

- [ ] **Step 2: Change the three caption assertions.** The table now has its name in `aria-label`.
  - `inbox-list-page.test.tsx:89`: `expect(html).toMatch(/<table [^>]*aria-label="Inboxes"/);`
  - `inbox-list-page.test.tsx:108` and `org-page.test.tsx:163`: `expect(html).toMatch(/<table [^>]*aria-label="Inboxes that need attention"/);`
- [ ] **Step 3: Write the failing page test in `inbox-list-page.test.tsx`.** `OTHER_ORG`, `INBOX`, `inboxPrnOf` and `operatedInbox` are imported there.

```tsx
it('shows the empty text and the Next link when the host has a next page and the console dropped all rows', async () => {
  env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG) })], nextPageToken: 'inboxes-2' }) });
  const html = await renderPage();
  expect(html).toMatch(/<h3[^>]*>You operate no inbox in this organization\.<\/h3>/);
  expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes?inboxes=all&amp;inboxPageToken=inboxes-2"`);
  expect(html).not.toContain('No more rows.');
});
```

- [ ] **Step 4: See the failures.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/integration/inbox-list-page.test.tsx tests/integration/org-page.test.tsx`. Expected: FAIL for the new unit tests and the three name assertions. The test of Step 3 passes already: it keeps the behaviour of today.
- [ ] **Step 5: Write `attention-table-definition.tsx`** (SPDX line, comment, `'use client'`). `rowId` is `row.inboxId`. Columns, all accessors: `agentName` "Agent" (`Link` with `<Untrusted>`, then the "Archived" badge, class `min-w-40 wrap-anywhere`), `principalLabel` "Principal" (class `break-all`), `access` "Your access", `deadEvents` "Dead events" (`Link` to `deadEventsHref`), `openApprovals` "Open approvals" (`Link` to `openApprovalsHref`). Each `Link` has `prefetch={false}`. Keep the comment on prefetch.
- [ ] **Step 6: Change `attention-table.tsx`.** Write the ten fields by name. `principalLabel` is `labels.get(row.principalPrn) ?? row.principalPrn`.
- [ ] **Step 7: Change the two pages.**
  - `ORG/page.tsx`: remove the `EmptyState` branch and its import. Pass `label="Inboxes that need attention"`, `emptyTitle="No inbox needs attention."` and `pager={null}`.
  - `ORG/inboxes/page.tsx`: remove the `footer`, the `EmptyState` branch and the unused imports. Pass `label` with the two texts of the `caption` of today, `emptyTitle` with the two titles of today, and `pager={tablePager({ label: 'Inboxes pages', … })}` with the two hrefs of today.
- [ ] **Step 8: See the tests pass.** Run the command of Step 4. Expected: PASS.
- [ ] **Step 9: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 10: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the attention table to the data table layer"`.

---

### Task 6: The run table

**Files:**
- Create: `ts/apps/agents-console/app/_components/run-table-definition.tsx`
- Modify: `ts/apps/agents-console/app/_components/run-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/inboxes/[inbox]/page.tsx:90-98,168-174`
- Test: `ts/apps/agents-console/tests/unit/console-tables.test.tsx`, `ts/apps/agents-console/tests/integration/inbox-page.test.tsx`

**Interfaces:**
- Consumes: `type ListLinks = { label: string; firstHref: string | null; nextHref: string | null }`, `tablePager(links: ListLinks): PagerProps | null` and `listPager(links: ListLinks)` from `./list-pager`. `Time({ value })` from `./time`. `tokensText(run)` and `RunPrivateFields({ run })` from `./run-parts`. `dataTableProps(node)` from `tests/support/elements`. In the test file: `ISO`, `PAGER`, `headers(html)`.
- Produces: `RunTable({ runs, pager = null }: { readonly runs: readonly RunView[]; readonly pager?: PagerProps | null })`, and `runsTable = defineDataTable<RunView>(…)`. The row type is `RunView` of `lib/operator-view.ts`, with `import type`.
- Produces, in the inbox page: the constant `links: ListLinks | null`. Task 7 uses it.

- [ ] **Step 1: Write the failing unit tests.** `RUN: RunView` has all 13 fields: `runId: 'r1'`, `status: 'failed'`, `report: 'line 1\nline 2'`, `errorClass: 'deterministic'`, `startedAt: ISO`, `finishedAt: null`, `inputTokens: '120'`, `outputTokens: null`, `privateState: 'visible'`, `finalOutput: '<img src=x>'`, `error: null`, `outputCut: true`, `errorCut: false`.

```tsx
describe('RunTable', () => {
  it('sends the 13 fields of the run view', () => {
    const [row] = dataTableProps(RunTable({ runs: [RUN] })).rows;
    expect(row).toStrictEqual(RUN);
    expect(Object.keys(row as object)).toHaveLength(13);
  });
  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<RunTable runs={[RUN]} />);
    expect(html).toMatch(/<table [^>]*data-testid="run-table"[^>]*aria-label="Runs of the inbox"/);
    expect(headers(html)).toEqual(['Started', 'Finished', 'Status', 'Error class', 'Tokens', 'Report', 'Output and error']);
    expect(html).toMatch(/<td [^>]*id="run-started-r1"[^>]*><time /);
    expect(html).toContain('data-testid="run-report">line 1\nline 2</td>');
    expect(html).toMatch(/<details><summary aria-describedby="run-started-r1"/);
    expect(html).toContain('120 in, ? out');
    expect(html).toContain('data-testid="run-output-cut">The output is cut.<');
    expect(html).toContain('&lt;img src=x&gt;');
    expect(html.match(/<time /g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });
  it('passes the pager and the empty text', () => {
    const props = dataTableProps(RunTable({ runs: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'This inbox has no runs.', headingLevel: 3 });
  });
});
```

- [ ] **Step 2: Write the failing page tests in `inbox-page.test.tsx`.** `divWith`, `renderPage`, `run`, `pending` and `operatedInbox` are there. The second test keeps the footer of the approvals, which are not a table.

```tsx
it('has the pager of the runs below the table, and no footer of the card', async () => {
  env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run()], nextPageToken: 'next-1' }) });
  const card = divWith(await renderPage({ tab: 'runs' }), 'data-testid="inbox-tab-content"');
  expect(card).toMatch(/<\/table><\/div><div><nav aria-label="Runs pages"/);
  expect(card).not.toContain('data-slot="card-footer"');
});

it('keeps the pager of the approvals in the footer of the card', async () => {
  env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listPendingApprovals: () => ({ approvals: [pending()], nextPageToken: 'next-1' }) });
  const card = divWith(await renderPage({ tab: 'approvals' }), 'data-testid="inbox-tab-content"');
  expect(divWith(card, 'data-slot="card-footer"')).toContain('aria-label="Approvals pages"');
});
```

- [ ] **Step 3: See the failures.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/integration/inbox-page.test.tsx`. Expected: FAIL for the new `RunTable` tests and the runs pager. The approvals test passes already.
- [ ] **Step 4: Write `run-table-definition.tsx`** (SPDX line, comment, `'use client'`). `rowId` is `row.runId`. The definition does not use `detail`.

| Column | Header | Cell | `cellProps` |
|---|---|---|---|
| `startedAt` | Started | `<Time>` | `id: run-started-{runId}` |
| `finishedAt` | Finished | `<Time>` | none |
| `status` | Status | the default | class `wrap-anywhere` |
| `errorClass` | Error class | the default | class `wrap-anywhere` |
| accessor function `tokensText`, id `tokens` | Tokens | the default | none |
| `report` | Report | the default, with no wrapper element | class `min-w-32 whitespace-pre-wrap wrap-anywhere`, `data-testid: 'run-report'` |
| display `private` | Output and error | the `<details>` of `run-table.tsx` with `RunPrivateFields` | class `min-w-48` |

- [ ] **Step 5: Change `run-table.tsx`.** Pass `runs` as `rows`. `label="Runs of the inbox"`, `data-testid="run-table"`, and the `empty` value of the test.
- [ ] **Step 6: Change the inbox page.** Replace the constant `footer` by `links`: the same condition and the same three values, or `null`. Then `const footer = links !== null && content.tab !== 'runs' ? listPager(links) : undefined;`. Remove the `EmptyState` branch of the runs. Pass `pager={links === null ? null : tablePager(links)}` to `RunTable`. The comment above `footer` must say which tab has its pager where.
- [ ] **Step 7: See the tests pass.** Run the command of Step 3. Expected: PASS.
- [ ] **Step 8: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 9: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the run table to the data table layer"`.

---

### Task 7: The event table

**Files:**
- Create: `ts/apps/agents-console/app/_components/event-table-definition.tsx`
- Modify: `ts/apps/agents-console/app/_components/event-table.tsx`, `ts/apps/agents-console/app/(console)/orgs/[org]/inboxes/[inbox]/page.tsx` (the constant `footer`, the events branch)
- Test: `ts/apps/agents-console/tests/unit/console-tables.test.tsx`, `ts/apps/agents-console/tests/unit/client-action-imports.test.ts`, `ts/apps/agents-console/tests/integration/operator-controls.test.tsx:139-170`, `ts/apps/agents-console/tests/integration/inbox-page.test.tsx:132,135-143`

**Interfaces:**
- Consumes: `links: ListLinks | null` in the inbox page, `tablePager(links)` and `listPager(links)` from `./list-pager`. `Time({ value })` from `./time`. `ReplayButton` and `type ReplayButtonProps` from `./replay-button`. `elementsNamed(node, name)` and `dataTableProps(node)` from `tests/support/elements`. In `console-tables.test.tsx`: `ORG`, `ISO`, `RTL`, `PAGER`, `headers(html)`. In `client-action-imports.test.ts`: `appModules()`, `reachedModules(modules, starts, resolveImport)`, `resolve`, `APP_ROOT`.
- Produces: `EventTable` with its props of today and `readonly pager?: PagerProps | null` (default `null`). The type of `events` stays `readonly EventSummaryView[]`.
- Produces, `event-table-definition.tsx`:

```ts
export type EventTableRow = {
  readonly eventId: string;
  /** The page of the event, with the lower-case id. */
  readonly href: string;
  /** The same page for the replay, with the id as the host sent it. */
  readonly openEventHref: string;
  readonly type: string;
  readonly source: string;
  readonly receivedAt: TimeView;
  readonly status: EventStatusName;
  readonly attempts: number;
  readonly deadReason: string | null;
  readonly screened: boolean;
  readonly waitingOnApproval: boolean;
  readonly replayCount: number;
  readonly replayedAt: TimeView;
  /** `null`: there was no replay, or the host gives no person. */
  readonly replayedByLabel: string | null;
};
export type EventTableContext = Pick<ReplayButtonProps, 'replayAction' | 'progressAction' | 'inboxPrn' | 'owner' | 'archived' | 'approvalsHref' | 'reloadHref'>;
export function replayCell(args: CellArgs<EventTableRow, EventTableContext, undefined>): ReactElement<ReplayButtonProps> | null;
export const eventsTable: DataTableDefinition<EventTableRow, EventTableContext>;
```

- [ ] **Step 1: Write the failing unit tests.** `EVENT_A: EventSummaryView` has the id `'0190A1E1-0000-7000-8000-0000000000C1'` (upper case), `type: RTL`, `source: RTL`, `receivedAt: null`, `status: 'dead'`, `attempts: 0`, `deadReason: 'unknown'`, `screened: true`, `waitingOnApproval: true`, `replayCount: 1`, `replayedAt: ISO`, `replayedBy: 'prn:p1'`. `EVENT_B` is `EVENT_A` with the id `'0190a1e1-0000-7000-8000-0000000000c2'`, `screened: false`, `replayCount: 0`, `replayedAt: null`. `PROPS` holds `orgId: ORG`, `inboxId: 'i1'`, `labels: new Map([['prn:p1', 'owner@example.test']])`, `reloadHref: '/reload'` and `replay: { inboxPrn: 'prn:inbox', owner: true, archived: false, canApprove: true }`.

```tsx
describe('EventTable', () => {
  const path = `/agents/orgs/${ORG}/inboxes/i1`;
  const rows = (events: readonly EventSummaryView[]): EventTableRow[] => dataTableProps(EventTable({ ...PROPS, events })).rows as EventTableRow[];
  const context = (): EventTableContext => dataTableProps(EventTable({ ...PROPS, events: [EVENT_A] })).context as unknown as EventTableContext;
  const button = (row: EventTableRow) => replayCell({ row: { id: row.eventId, original: row }, getValue: () => undefined, context: context() });

  it('sends exactly the fields of the view row', () => {
    const { replayedBy, ...shown } = EVENT_A;
    expect(replayedBy).toBe('prn:p1');
    expect(rows([EVENT_A])).toStrictEqual([{ ...shown, href: `${path}/events/${EVENT_A.eventId.toLowerCase()}`, openEventHref: `${path}/events/${EVENT_A.eventId}`, replayedByLabel: 'owner@example.test' }]);
  });
  it('gives no name when there was no replay or the host gives no person, and the PRN when there is no label', () => {
    const labels = (events: readonly EventSummaryView[]): unknown[] => rows(events).map((row) => row.replayedByLabel);
    expect(labels([EVENT_B, { ...EVENT_A, replayedBy: '' }, { ...EVENT_A, replayedBy: 'prn:p2' }])).toEqual([null, null, 'prn:p2']);
  });
  it('gives the replay its context, with no organization id and no inbox id', () => {
    expect(Object.keys(context()).sort()).toEqual(['approvalsHref', 'archived', 'inboxPrn', 'owner', 'progressAction', 'reloadHref', 'replayAction']);
    expect(context()).toMatchObject({ inboxPrn: 'prn:inbox', owner: true, archived: false, approvalsHref: `${path}?tab=approvals`, reloadHref: '/reload' });
  });
  it('keys the Replay button by the event id, the replay count and the status', () => {
    const [row] = rows([EVENT_A]) as [EventTableRow];
    expect(button(row)?.key).toBe(`${EVENT_A.eventId}:1:dead`);
    expect(button({ ...row, replayCount: 2 })?.key).toBe(`${EVENT_A.eventId}:2:dead`);
    expect(button({ ...row, status: 'pending' })).toBeNull();
  });
  it('gives each of two dead events the values of its own row', () => {
    const [a, b] = rows([EVENT_A, EVENT_B]).map((row) => button(row)?.props);
    expect(a).toMatchObject({ eventId: EVENT_A.eventId.toLowerCase(), screened: true, eventType: RTL, receivedAt: null, openEventHref: `${path}/events/${EVENT_A.eventId}`, describedBy: `event-type-${EVENT_A.eventId} event-received-${EVENT_A.eventId}` });
    expect(b).toMatchObject({ eventId: EVENT_B.eventId, screened: false, describedBy: `event-type-${EVENT_B.eventId} event-received-${EVENT_B.eventId}` });
  });
  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<EventTable {...PROPS} events={[EVENT_A]} />);
    expect(html).toMatch(/<table [^>]*data-testid="event-table"[^>]*aria-label="Events of the inbox"/);
    expect(headers(html)).toEqual(['Received', 'Type', 'Source', 'Status', 'Attempts', 'Replays', 'Action']);
    // The host gave no time, so the link has the text "Event".
    expect(html).toContain(`<a href="${path}/events/${EVENT_A.eventId.toLowerCase()}">Event</a>`);
    for (const id of [`event-received-${EVENT_A.eventId}`, `event-type-${EVENT_A.eventId}`]) expect(html).toContain(`id="${id}"`);
    expect(html.match(new RegExp(`<bdi>${RTL}</bdi>`, 'g'))?.length).toBeGreaterThanOrEqual(2);
    expect(html).toContain('Dead<span data-testid="dead-reason"> (unknown)</span>');
    expect(html).toContain('Waits for an approval');
    expect(html).toContain('>0</td>');
    expect(html).toMatch(/data-testid="replays">1 \(last <time [^>]*>[^<]*<\/time> by owner@example\.test\)<\/td>/);
  });
  it('passes the pager and the empty text', () => {
    const props = dataTableProps(EventTable({ ...PROPS, events: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'No event has this status.', headingLevel: 3 });
  });
});
```

- [ ] **Step 2: Write the failing guard in `client-action-imports.test.ts`.** The first test of the file reads all files. This test shows that it covers the definitions.

```ts
it.each(['agent', 'external-agent', 'inbox', 'attention', 'run', 'event'])('the definition of the %s table is a client module, and it reaches no action and no server-only module', (name) => {
  const modules = appModules();
  const file = path.join(APP_ROOT, 'app/_components', `${name}-table-definition.tsx`);
  expect(modules.get(file)?.client).toBe(true);
  const reached = [...reachedModules(modules, [file], resolve)].map((entry) => modules.get(entry));
  expect(reached.some((module) => module?.server === true)).toBe(false);
  expect(reached.some((module) => module?.valueImports.includes('server-only') === true)).toBe(false);
});
```

- [ ] **Step 3: Change the two tests of `operator-controls.test.tsx:139-170`.** Both keep their setup and the call of `EventTable`. The button is now in a cell, so the tests read the props of `DataTable`.
  - The first test gets the name "gives the table the values of the key of each button, and keeps the page token in the reload link". After `const rendered = EventTable(table?.props as never);`:

```tsx
const props = dataTableProps(rendered);
expect(props.rows).toMatchObject([{ eventId: EVENT, replayCount: 2, status: 'dead' }]);
expect(String(props.context?.['reloadHref'])).toContain('pageToken=tok-1');
expect(String(props.context?.['reloadHref'])).toContain('tab=events');
```

  - The second test ends with `expect(dataTableProps(EventTable(table?.props as never)).context?.['approvalsHref']).toBe(expected);`.
- [ ] **Step 4: Change `inbox-page.test.tsx`.**
  - Line 132: `expect(html).toMatch(/<table [^>]*aria-label="Events of the inbox"/);`
  - Lines 135-143: rename the test to "puts the filter into the actions of the card, and the pager below the table". Replace the last assertion by `expect(card).toMatch(/<\/table><\/div><div><nav aria-label="Events pages"/);` and `expect(card).not.toContain('data-slot="card-footer"');`.
  - Add a test in the events `describe`: "says that there are no more rows on a page after the end of the events, and links the first page". The handler is `listInboxEvents: () => ({ events: [] })`, and the query is `{ pageToken: 'abc' }`. Expect "No more rows." and "First page". Expect no "No event has this status.".
- [ ] **Step 5: See the failures.** Run `cd $W/ts/apps/agents-console && pnpm exec vitest run tests/unit/console-tables.test.tsx tests/unit/client-action-imports.test.ts tests/integration/operator-controls.test.tsx tests/integration/inbox-page.test.tsx`. Expected: FAIL. The import of `event-table-definition` does not resolve.
- [ ] **Step 6: Write `event-table-definition.tsx`** (SPDX line, comment, `'use client'`). Import the types of `lib/operator-view` and `ReplayButtonProps` with `import type`. Import nothing from the actions file. Move `STATUS_TEXT` here. `rowId` is `row.eventId`. Copy the JSX of the cells from `event-table.tsx`, with the row fields in place of the calls.

| Column | Header | `cellProps` |
|---|---|---|
| accessor `receivedAt` | Received | `id: event-received-{eventId}` |
| accessor `type` | Type | `id: event-type-{eventId}`, class `min-w-32 wrap-anywhere` |
| accessor `source` | Source | class `min-w-32 wrap-anywhere` |
| accessor `status` | Status | none |
| accessor `attempts` | Attempts | none |
| accessor `replayCount` | Replays | `data-testid: 'replays'` |
| display `action`, `cell: replayCell` | Action | class `min-w-40` |

  `replayCell` returns `null` for a status that is not `dead`. For a dead event it returns `ReplayButton` as the root element, with the `key` and the props of `event-table.tsx:91-106`. A comment says why the key must stay on the root element of the cell.
- [ ] **Step 7: Change `event-table.tsx`.** It imports the two Server Actions and passes them in `context`. It writes the 14 row fields by name. `href` uses `event.eventId.toLowerCase()`, and `openEventHref` uses `event.eventId`. `approvalsHref` is the `Approvals` link of today, or `null` when `replay.canApprove` is false. `label="Events of the inbox"`, `data-testid="event-table"`, and the `empty` value of the test.
- [ ] **Step 8: Change the inbox page.** Remove the `EmptyState` branch of the events. Pass `pager={links === null ? null : tablePager(links)}`. The footer is now only for the approvals: `const footer = links !== null && content.tab === 'approvals' ? listPager(links) : undefined;`. Keep the import of `EmptyState`: the approvals use it. Correct the comment above.
- [ ] **Step 9: See the tests pass.** Run the command of Step 5. Expected: PASS. If the test "no chunk of the build …" fails because there is no build, continue: Step 11 makes the build.
- [ ] **Step 10: STOP RULE (section 7).** The key test of Step 1 must pass with the key on the root element of `replayCell`. If you cannot make it pass without a change of the layer, **stop and report. Do not change `ts/packages`, and do not work around it.** Task 8 proves the remount in a browser.
- [ ] **Step 11: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0. This includes "no chunk of the build holds the id of a Server Action".
- [ ] **Step 12: Commit.** `git add ts/apps/agents-console && git commit -m "refactor(ts): move the event table to the data table layer"`.

---

### Task 8: The browser tests

**Files:**
- Create: `ts/apps/agents-console/tests/e2e/tables.spec.ts`
- Modify: `ts/apps/agents-console/tests/e2e/replay-dialogs.spec.ts` (one import, one test after line 160)

**Interfaces:**
- Consumes: `signInAt(page, harness, path)`, `signIn`, `open(page, harness, path)`, `hostCalls(harness, method)`, `AGENTS_PATH`, `EVENTS_TAB_PATH`, `INBOX_A_PATH` from `./support/ops-page` (`signIn` from `./support/login`), and `expect`, `test` from `./support/harness`. The key is in `replayCell` of `app/_components/event-table-definition.tsx`. The column "Version" is in `agent-table-definition.tsx`.
- Produces: no name for a later task.

One spec runs with `cd $W/ts/apps/agents-console && pnpm exec playwright test tests/e2e/<file>`. It reads the build, so first run `moon run agents-console-ts:build` from `$W`. The tests of this task check code that exists, so the negative controls are the proof that they can fail.

- [ ] **Step 1: Write the key test in `replay-dialogs.spec.ts`.** Add `hostCalls` to the import from `./support/ops-page`.

```ts
// The key of the Replay button must make a new button inside the data table (SMA-1136). The test stays on one
// filter: a change of the filter removes the row, and then the test passes with no key.
test('a second death gives a new Replay button on the Events tab after a client navigation to the same filter', async ({ page, harness }) => {
  harness.useWorld({ ops: { secondDeath: true, pendingReads: 1 } });
  await signInAt(page, harness, EVENTS_TAB_PATH);
  await page.evaluate(() => {
    document.documentElement.dataset['e2eMark'] = 'kept';
  });
  await startReplay(page);
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'dead', { timeout: 30_000 });

  const reads = hostCalls(harness, 'ListInboxEvents').length;
  await page.getByTestId('status-dead').click();
  await expect.poll(() => hostCalls(harness, 'ListInboxEvents').length).toBeGreaterThan(reads);
  await expect(page.getByTestId('replay-progress')).toHaveCount(0);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await expect(page.locator('html')).toHaveAttribute('data-e2e-mark', 'kept');
});
```

- [ ] **Step 2: Write `tables.spec.ts`.** The header comment says: `pageerror` sees a hydration error, and `console` sees a `console.error` call.

```ts
function clientErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  page.on('pageerror', (error) => errors.push(error.message));
  return errors;
}

test('the two tables of the Agents page hydrate with no error, and the pager is a client link', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  const errors = clientErrors(page);
  await open(page, harness, AGENTS_PATH);
  await expect(page.getByRole('table', { name: 'Agents', exact: true })).toBeVisible();
  await expect(page.getByRole('table', { name: 'External agents', exact: true })).toBeVisible();
  await page.getByRole('navigation', { name: 'Agents pages', exact: true }).getByRole('link', { name: 'Next' }).click();
  await expect(page.getByTestId('agent-table').locator('tbody tr')).toHaveCount(1);
  expect(errors).toEqual([]);
});

test('the events table and the runs table of the inbox page hydrate with no error', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  const errors = clientErrors(page);
  await open(page, harness, EVENTS_TAB_PATH);
  await expect(page.getByRole('table', { name: 'Events of the inbox' })).toBeVisible();
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await open(page, harness, `${INBOX_A_PATH}?tab=runs`);
  const runs = page.getByRole('table', { name: 'Runs of the inbox' });
  await runs.getByText('Show', { exact: true }).first().click();
  await expect(runs.getByTestId('run-private').first()).toBeVisible();
  expect(errors).toEqual([]);
});
```

- [ ] **Step 3: Run the two specs.** From `$W`, `moon run agents-console-ts:build`. Then `cd ts/apps/agents-console && pnpm exec playwright test tests/e2e/tables.spec.ts tests/e2e/replay-dialogs.spec.ts`. Expected: PASS. If a console error has a cause outside the tables, report its text. Do not add a filter for it.
- [ ] **Step 4: STOP RULE (section 7).** If the key test fails, find which assertion fails.
  - The poll of `ListInboxEvents` fails: the click got no new data, so the test proves nothing about the key.
  - The poll passes, and `replay-progress` stays or `replay-button` is absent: the changed key does not make a new button.

  In both cases **stop and report the failed assertion. Do not change `ts/packages`, do not change the key, and do not change the test.** The layer can need a change, and the user decides on it.
- [ ] **Step 5: Negative control of the key. Run it one time, and do not commit it.** With an edit, remove the `key` from `replayCell`. Build again. Run `pnpm exec playwright test tests/e2e/replay-dialogs.spec.ts -g "a second death gives a new Replay button"`. Expected: FAIL at `replay-progress` with the count 0. Write down the failure text. Put the key back with an edit.
- [ ] **Step 6: Negative control of the hydration tests. Run it one time, and do not commit it.** With an edit, change two cells to show `typeof window === 'undefined' ? 'server' : 'browser'`: the column "Version" in `agent-table-definition.tsx`, and the column "Attempts" in `event-table-definition.tsx`. Build again. Run `pnpm exec playwright test tests/e2e/tables.spec.ts`. Expected: both tests FAIL at `expect(errors).toEqual([])` with a React hydration error. Write down the text. Put both cells back with an edit.
- [ ] **Step 7: Make a clean build.** `git -C $W status --short` shows only the two e2e files. Delete the build output `$W/ts/apps/agents-console/.next`, because a restore from the Moon cache does not remove the files of the control builds. Run `moon run agents-console-ts:build`.
- [ ] **Step 8: Run the full tier.** From `$W`, `moon run agents-console-ts:test-e2e`. Expected: PASS. No other spec changes, `admin-privacy.spec.ts` and `token-leak.spec.ts` included. If `layout.spec.ts:35` fails, it is not evidence against this work: report it, and run the tier again one time.
- [ ] **Step 9: Full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 10: Commit.** `git add ts/apps/agents-console && git commit -m "test(ts): browser tests of the agents-console data tables"`. The report has the failure texts of Steps 5 and 6.

---

### Task 9: The proof of the goal and the README

**Files:**
- Modify: `ts/apps/agents-console/README.md` ("Patterns of the pages", "Rules that the code depends on", "Known limits")

**Interfaces:**
- Consumes: the six files `app/_components/*-table-definition.tsx`, and `tablePager` and `listPager` of `app/_components/list-pager.tsx`.
- Produces: nothing for a later task.

- [ ] **Step 1: Prove the goal.** From `$W`, run `grep -rnwE 'Table|TableHeader|TableBody|TableRow|TableHead|TableCell' ts/apps/agents-console/app ts/apps/agents-console/lib`. Expected: no output and exit 1. If a line shows an import or an element, that file is not done. If it is only a comment, change the comment. Do not add a lint rule: SMA-1138 adds it.
- [ ] **Step 2: Prove that the parts have one copy.** Run `grep -rnE 'function (Time|RunFacts|RunPrivateFields|tokensText|ExternalAgentState)\b' ts/apps/agents-console/app`. Expected: exactly five lines, in `time.tsx`, `run-parts.tsx` (three) and `external-agent-state.tsx`.
- [ ] **Step 3: Prove the scope.** Run `git diff --name-only origin/main...HEAD`. Expected: each path starts with `ts/apps/agents-console/` or `docs/`. `ts/pnpm-lock.yaml` and `ts/apps/agents-console/package.json` are not in the list.
- [ ] **Step 4: Update the README of the app.** Add these lines:
  - "Patterns of the pages": "A table is a `DataTable`. `app/_components/<name>-table.tsx` is a server component that makes the view rows. `<name>-table-definition.tsx` is the client file with the columns. A row holds only the fields that the table reads, because each field goes to the browser."
  - "Patterns of the pages": "A table shows its own pager (`tablePager`). The approvals are not a table, so their pager is in the footer of the card (`listPager`)."
  - "Rules that the code depends on": "The cell of the Replay button keeps the `key` on its root element. A second death of an event changes the key, and the user gets a new button."
  - "Known limits": "A page after the end of a list shows "No more rows." and a First page link."

  The sentence on `Agent` and `Inbox` messages in "Rules that the code depends on" stays correct. Do not change it.
- [ ] **Step 5: Last full check.** From `$W`, run `moon run agents-console-ts:typecheck agents-console-ts:test ts:lint ts:fmt`, and then `moon run agents-console-ts:test-e2e`. Expected: exit 0 for both.
- [ ] **Step 6: Commit.** `git add ts/apps/agents-console && git commit -m "docs(ts): describe the data tables of the agents console"`.

---

## Differences from the spec

1. **The privacy test of the agents page (section 8) cannot use `flightOf` on the page.** `flightOf` records the props of each element, also of a server component (`tests/integration/operator-support.tsx:221`). `AgentTable` stays a server component that takes `Agent` messages (section 1, and `tests/unit/agent-definition.test.tsx:93` renders it with one). So the text of the page always has the markers, although the browser never gets them. Task 2 calls `flightOf` on the output of `AgentTable`, which is what goes to the browser, and it checks the HTML of the full page. A control shows that the input has the markers.
2. **`listPager` has a second user that stays.** Section 5 says that it stays for `approvals/page.tsx`. The Approvals tab of the inbox page uses it too (`ORG/inboxes/[inbox]/page.tsx:91-98`, with the list at lines 175-181), and that list is not a table. Its pager stays in the footer of the card. Task 6 adds a test for it.
3. **Test (a) of section 7 calls an exported function.** A definition is opaque (`ts/packages/paigasus-ui/src/data-table/types.ts:82-83`), so a test cannot get a cell renderer from it without a read of the internals of the layer. Task 7 exports the renderer of the "Action" column as `replayCell`, and the definition uses the same function.
