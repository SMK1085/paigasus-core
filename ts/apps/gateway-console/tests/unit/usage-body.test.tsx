// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// What a usage page shows below its head (SMA-1149): the frame with the filter bar, and the cards,
// charts and tables of the Usage page.
import type { ReactNode } from 'react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { reportLinks } from '../../app/(console)/logs/links';
import { UsageFrame } from '../../app/(console)/usage/frame';
import type { FacetsView, UsageLoad } from '../../app/(console)/usage/load';
import { parseUsageQuery, type RawQuery, type UsageRange } from '../../app/(console)/usage/query';
import { UsageBody } from '../../app/(console)/usage/usage-body';
import { reportView } from '../../app/(console)/usage/view';
import { answer, point, UsageDimension, UsageVisibility } from '../support/usage-answers';
import { expectNoAxeViolations } from '../support/axe';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

afterEach(cleanup);

const ORG = '0190a100-0000-7000-8000-00000000000a';
const PATH = `/gateway/orgs/${ORG}/usage`;
// A link of the same zone has no base path: Next adds it.
const LOGS = `/orgs/${ORG}/logs`;
const KEY = '0190a1e5-0000-7000-8000-0000000000b1';
const TEAM = '0190a1b2-0000-7000-8000-00000000d003';
const PROJECT = '0190a1c3-0000-7000-8000-00000000d004';
const LONG = 'a-local-server/' + 'quantised-and-fine-tuned-'.repeat(4);
const NOW = new Date('2026-12-31T23:30:00Z');
const FACETS: FacetsView = { models: [{ value: 'gpt', label: 'gpt' }], keys: [], teams: [], projects: [], failed: false, view: 'scope' };

const ALL_BREAKDOWNS = [
  { dimension: UsageDimension.MODEL, rows: [{ id: 'm1', name: 'gpt', totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, estimatedRequests: 1n, inputTokens: 100n } }] },
  { dimension: UsageDimension.API_KEY, rows: [{ id: KEY, name: 'other-bot', keyPrefix: 'pgs_9z', totals: { requests: 3n } }] },
  { dimension: UsageDimension.TEAM, rows: [{ id: TEAM, name: 'Team one', totals: { requests: 3n, inputTokens: 100n, estimatedRequests: 1n } }] },
  { dimension: UsageDimension.PROJECT, rows: [{ id: PROJECT, name: 'Project one', totals: { requests: 3n } }] },
];

type AnswerInput = NonNullable<Parameters<typeof answer>[0]>;

function okLoad(input: AnswerInput = {}, raw: RawQuery = {}): UsageLoad {
  const parsed = parseUsageQuery(raw, NOW);
  if (!parsed.ok) throw new Error(parsed.message);
  const range: UsageRange = parsed.range;
  const report = reportView(
    answer({
      totals: { requests: 3n, succeeded: 2n, upstreamErrors: 1n, inputTokens: 100n, outputTokens: 50n, estimatedRequests: 1n },
      series: [point(range.since.toISOString(), { requests: 3n, succeeded: 2n, upstreamErrors: 1n })],
      breakdowns: ALL_BREAKDOWNS,
      ...input,
    }),
    range,
  );
  return { kind: 'ok', query: parsed.query, facets: FACETS, range, scope: { kind: 'organization', orgId: 'x' }, report };
}

async function show(load: UsageLoad): Promise<ReturnType<typeof render>> {
  if (load.kind === 'unavailable' || load.kind === 'page-error') throw new Error('the frame does not show this load');
  const frame = await UsageFrame({
    load,
    path: PATH,
    page: 'usage',
    children: (report, range) => <UsageBody report={report} range={range} links={reportLinks(report, { kind: 'organization', orgId: ORG }, load.query, range)} />,
  });
  return render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {frame}
    </ZoneProvider>,
  );
}

const region = (name: string): HTMLElement => screen.getByRole('region', { name });
const regionNames = (): (string | null)[] => screen.queryAllByRole('region').map((element) => document.getElementById(element.getAttribute('aria-labelledby') ?? '')?.textContent ?? null);

describe('the administrator view', () => {
  it('has the two charts and the four tables', async () => {
    await show(okLoad());
    expect(regionNames()).toEqual(['Requests', 'Tokens', 'By model', 'By API key', 'By team', 'By project']);
    // 7 days: one row for each bucket, and the head row.
    expect(within(region('Requests')).getByRole('table', { name: 'Requests' }).querySelectorAll('tbody tr')).toHaveLength(7);
    expect(within(region('Tokens')).getByRole('table', { name: 'Tokens' })).toBeTruthy();
    expect(screen.queryByText('You see your own calls. Calls of API keys are not included.')).toBeNull();
  });

  it('has the stat cards', async () => {
    await show(okLoad());
    for (const label of ['Requests', 'Failed', 'Refused', 'Tokens']) expect(screen.getAllByText(label).length).toBeGreaterThan(0);
    expect(screen.getByText('33% of the requests are estimated')).toBeTruthy();
  });

  it('marks an estimate where there is no column for it', async () => {
    await show(okLoad());
    expect(within(region('By team')).getByText('est.').getAttribute('title')).toBe('A part of this value is an estimate.');
    expect(within(region('By model')).queryByText('est.')).toBeNull();
    expect(within(region('By model')).getByRole('columnheader', { name: 'Estimated' })).toBeTruthy();
  });

  it('says that the last day is not complete', async () => {
    await show(okLoad());
    expect(within(region('Requests')).getByText('The last day is not complete.')).toBeTruthy();
  });

  it('says that the last hour is not complete for an hour range', async () => {
    await show(okLoad({}, { range: '24h' }));
    expect(within(region('Requests')).getByText('The last hour is not complete.')).toBeTruthy();
  });

  it('says nothing about cancelled requests when there are none, and says it when there are some', async () => {
    await show(okLoad());
    expect(screen.queryByText('Cancelled requests are not in this chart.')).toBeNull();
    cleanup();
    await show(okLoad({ totals: { requests: 3n, cancelled: 1n } }));
    expect(within(region('Requests')).getByText('Cancelled requests are not in this chart.')).toBeTruthy();
  });

  it('puts the row Other last', async () => {
    await show(okLoad({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'a', name: 'alpha' }], other: { requests: 4n } }] }));
    const names = within(region('By model'))
      .getAllByRole('rowheader')
      .map((cell) => cell.textContent);
    expect(names).toEqual(['alpha', 'Other']);
  });

  it('has no table for a breakdown that is not in the answer', async () => {
    await show(okLoad({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [] }] }));
    expect(regionNames()).toEqual(['Requests', 'Tokens', 'By model']);
  });

  it('shows the key with its prefix', async () => {
    await show(okLoad());
    expect(within(region('By API key')).getByText('pgs_9z')).toBeTruthy();
    expect(within(region('By API key')).getByRole('columnheader', { name: 'Service account' })).toBeTruthy();
  });

  it('has no axe violation', async () => {
    const view = await show(okLoad());
    await expectNoAxeViolations(view.container);
  });
});

describe('the own view', () => {
  const own = () => okLoad({ visibility: UsageVisibility.OWN });

  it('has the member line, only the table by model, and no field of another person', async () => {
    await show(own());
    expect(screen.getByText('You see your own calls. Calls of API keys are not included.')).toBeTruthy();
    expect(regionNames()).toEqual(['Requests', 'Tokens', 'By model']);
    for (const label of ['Calls', 'Team', 'Project', 'API key']) expect(screen.queryByLabelText(label)).toBeNull();
    expect(screen.queryByText('other-bot')).toBeNull();
    expect(screen.queryByText(/User calls/)).toBeNull();
  });

  it('has no axe violation', async () => {
    const view = await show(own());
    await expectNoAxeViolations(view.container);
  });
});

describe('the calls line', () => {
  it('counts the system calls that are not included, and links to them with the other filters', async () => {
    await show(okLoad({ excludedSystemRequests: 340n }, { model: 'gpt' }));
    expect(screen.getByTestId('calls-line').textContent).toBe('User calls. 340 system calls are not included.');
    const link = screen.getByRole('link', { name: '340' });
    expect(link.getAttribute('href')).toBe('/orgs/0190a100-0000-7000-8000-00000000000a/usage?calls=system&model=gpt');
  });

  it.each([
    [0n, 'User calls.'],
    [1n, 'User calls. 1 system call is not included.'],
  ])('has the text for %s excluded calls', async (count, text) => {
    await show(okLoad({ excludedSystemRequests: count }));
    expect(screen.getByTestId('calls-line').textContent).toBe(text);
  });

  it.each([
    ['system', 'Calls of the tool policy judge. No user asked for them.'],
    ['all', 'User calls and system calls.'],
  ])('has the text of the choice %s', async (calls, text) => {
    await show(okLoad({}, { calls }));
    expect(screen.getByTestId('calls-line').textContent).toBe(text);
  });
});

describe('the empty view', () => {
  const EMPTY = { totals: {}, series: [], breakdowns: ALL_BREAKDOWNS };

  it('has a heading, and no card, no chart and no table', async () => {
    await show(okLoad(EMPTY));
    expect(screen.getByRole('heading', { name: 'No requests in this period.' })).toBeTruthy();
    expect(screen.queryAllByRole('region')).toHaveLength(0);
    expect(screen.queryAllByRole('table')).toHaveLength(0);
    expect(screen.queryByText('Refused')).toBeNull();
    expect(screen.queryByRole('link', { name: 'Remove all filters' })).toBeNull();
  });

  it('has a way out when a filter is set', async () => {
    await show(okLoad(EMPTY, { model: 'x' }));
    expect(screen.getByRole('link', { name: 'Remove all filters' }).getAttribute('href')).toBe('/orgs/0190a100-0000-7000-8000-00000000000a/usage');
  });

  it('has the way out in the own view of a member with a key in the URL', async () => {
    await show(okLoad({ ...EMPTY, visibility: UsageVisibility.OWN }, { key: '0190a1e5-0000-7000-8000-0000000000a1' }));
    expect(screen.getByRole('link', { name: 'Remove all filters' })).toBeTruthy();
    expect(screen.getByText('You see your own calls. Calls of API keys are not included.')).toBeTruthy();
  });

  it('has no axe violation', async () => {
    const view = await show(okLoad(EMPTY, { model: 'x' }));
    await expectNoAxeViolations(view.container);
  });
});

describe('the other states', () => {
  const query = parseUsageQuery({}, NOW).query;
  const error = { presentation: 'degraded', correlationId: 'c-1', transport: { kind: 'grpc', code: 14, codeName: 'Unavailable' } } as unknown as PaigasusError;

  it('keeps the filter bar for a section error, and names no service', async () => {
    const view = await show({ kind: 'section-error', query, facets: FACETS, error });
    expect(screen.getByRole('search', { name: 'Filter usage' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Usage is not available' })).toBeTruthy();
    expect(view.container.textContent).not.toContain('IAM');
    expect(screen.queryAllByRole('table')).toHaveLength(0);
  });

  it('puts a date message on the field From, and keeps the typed date', async () => {
    const parsed = parseUsageQuery({ range: 'custom', from: '2026-02-30', to: '2026-03-01' }, NOW);
    if (parsed.ok) throw new Error('the query must be refused');
    await show({ kind: 'refused', query: parsed.query, facets: FACETS, message: parsed.message });
    const from = screen.getByLabelText<HTMLInputElement>('From');
    expect(from.value).toBe('2026-02-30');
    expect(from.getAttribute('aria-invalid')).toBe('true');
    const ids = (from.getAttribute('aria-describedby') ?? '').split(' ');
    expect(ids.map((id) => document.getElementById(id)?.textContent)).toContain('Enter dates such as 2026-12-31.');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('shows another message as an alert in the form', async () => {
    await show({ kind: 'refused', query, facets: FACETS, message: 'The gateway refused this filter. Change it and try again.' });
    expect(within(screen.getByRole('search')).getByRole('alert').textContent).toBe('The gateway refused this filter. Change it and try again.');
  });

  it('says the loss in a status line', async () => {
    await show(okLoad({ losses: { someMissing: true, records: 120n } }));
    expect(screen.getByRole('status').textContent).toBe('About 120 requests are missing in this period, because the usage store was not available.');
  });

  it('keeps the filter values in the fields', async () => {
    await show(okLoad({}, { range: '30d', calls: 'all', model: 'gpt' }));
    expect(screen.getByLabelText<HTMLSelectElement>('Range').value).toBe('30d');
    expect(screen.getByLabelText<HTMLSelectElement>('Calls').value).toBe('all');
    expect(screen.getByLabelText<HTMLSelectElement>('Model').value).toBe('gpt');
    expect(screen.getByRole('button', { name: 'Apply' })).toBeTruthy();
  });
});

describe('the filter lists that failed', () => {
  const TEXT = 'The filter lists are not available. Try again in a moment.';
  const TEAM = '0190a1b2-0000-7000-8000-0000000000e2';

  function failedLoad(input: AnswerInput = {}, raw: RawQuery = {}): UsageLoad {
    const load = okLoad(input, raw);
    if (load.kind !== 'ok') throw new Error('the load must be ok');
    // What facetsView gives when the call fails: each list holds the selected value only.
    const teams = load.query.team === null ? [] : [{ value: load.query.team, label: load.query.team }];
    return { ...load, facets: { models: [], keys: [], teams, projects: [], failed: true, view: null } };
  }

  it('says so at the filter bar, in a status line that names no service', async () => {
    await show(failedLoad());
    const line = within(screen.getByRole('search', { name: 'Filter usage' })).getByRole('status');
    expect(line.textContent).toBe(TEXT);
    expect(line.textContent).not.toContain('IAM');
    expect(screen.getByRole('region', { name: 'Requests' })).toBeTruthy();
  });

  it('keeps the value of the URL selected in its list', async () => {
    await show(failedLoad({}, { team: TEAM }));
    const team = screen.getByLabelText<HTMLSelectElement>('Team');
    expect(team.value).toBe(TEAM);
    expect(team.selectedOptions[0]?.textContent).toBe(TEAM);
  });

  it('says so in the own view too', async () => {
    await show(failedLoad({ visibility: UsageVisibility.OWN }));
    expect(screen.getByRole('status').textContent).toBe(TEXT);
  });

  it('says nothing when the lists did not fail', async () => {
    await show(okLoad());
    expect(screen.queryByText(TEXT)).toBeNull();
  });

  it('has no axe violation', async () => {
    const view = await show(failedLoad());
    await expectNoAxeViolations(view.container);
  });
});

describe('the names of a tenant', () => {
  const long = `${'m'.repeat(255)}x`;

  it.each([
    ['HTML text', '<img src=x onerror=1>', '<img src=x onerror=1>'],
    ['a bidi mark', 'a\u202Eb', 'a[U+202E]b'],
    ['256 characters', long, long],
  ])('shows %s as text', async (_name, name, shown) => {
    const view = await show(okLoad({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'a', name }] }] }));
    const text = within(region('By model')).getByText(shown);
    // One line with the whole text in the title (SMA-1164).
    expect(text.className).toContain('truncate');
    expect(text.getAttribute('title')).toBe(shown);
    expect(view.container.querySelector('img')).toBeNull();
  });
});

describe('the links to the requests', () => {
  const link = (name: string, text: string): HTMLAnchorElement => within(region(name)).getByRole('link', { name: text });

  it('links the name of a model, key, team and project row, with no prefetch', async () => {
    await show(okLoad());
    const at = '1798761600';
    for (const [name, text, query] of [
      ['By model', 'gpt', `model=gpt&at=${at}`],
      ['By API key', 'other-bot', `key=${KEY}&at=${at}`],
      ['By team', 'Team one', `team=${TEAM}&at=${at}`],
      ['By project', 'Project one', `project=${PROJECT}&at=${at}`],
    ] as const) {
      expect(link(name, text).getAttribute('href')).toBe(`${LOGS}?${query}`);
      expect(link(name, text).getAttribute('data-prefetch')).toBe('false');
    }
  });

  it('gives no link to the row Other and to the card Failed', async () => {
    await show(
      okLoad({
        breakdowns: [
          { dimension: UsageDimension.MODEL, rows: [{ id: 'm1', name: 'gpt' }], other: { requests: 4n } },
          { dimension: UsageDimension.TEAM, rows: [{ id: TEAM, name: 'Platform Team' }], other: { requests: 4n } },
        ],
      }),
    );
    // "Other" can hold a second model with the name of a visible row, so no model has a link.
    expect(within(region('By model')).queryAllByRole('link')).toHaveLength(0);
    expect(within(region('By team')).getAllByRole('link')).toHaveLength(1);
    expect(screen.getAllByText('Failed')[0]?.closest('a')).toBeNull();
  });

  it('cuts a long name on one line, with the whole name in the title', async () => {
    await show(okLoad({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'm1', name: LONG }] }] }));
    const name = within(region('By model')).getByText(LONG);
    expect(name.getAttribute('title')).toBe(LONG);
    expect(name.className).toContain('truncate');
    // On a narrow window the name column is narrow and the headers wrap, so the table scrolls less.
    expect(name.closest('th')?.className).toContain('min-w-14 sm:min-w-32');
    for (const header of within(region('By model')).getAllByRole('columnheader').slice(1)) {
      expect(header.className.split(' ')).toContain('sm:whitespace-nowrap');
      expect(header.className.split(' ')).not.toContain('whitespace-nowrap');
    }
    // The numbers stay on one line and are never cut.
    for (const cell of within(region('By model')).getAllByRole('cell')) {
      expect(cell.className).toContain('whitespace-nowrap');
      expect(cell.className).not.toContain('truncate');
    }
  });
});
