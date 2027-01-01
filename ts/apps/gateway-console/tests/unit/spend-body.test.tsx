// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The cards, the chart and the tables of the Spend page (SMA-1150). A missing price is never $0.
import type { ReactNode } from 'react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { reportLinks } from '../../app/(console)/logs/links';
import { UsageFrame } from '../../app/(console)/usage/frame';
import type { FacetsView, UsageLoad } from '../../app/(console)/usage/load';
import { parseUsageQuery, type RawQuery } from '../../app/(console)/usage/query';
import { SpendBody } from '../../app/(console)/usage/spend-body';
import { reportView } from '../../app/(console)/usage/view';
import { expectNoAxeViolations } from '../support/axe';
import { answer, point, UsageDimension, UsageVisibility } from '../support/usage-answers';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

afterEach(cleanup);

const ORG = '0190a100-0000-7000-8000-00000000000a';
const PATH = `/gateway/orgs/${ORG}/spend`;
// A link of the same zone has no base path: Next adds it.
const LOGS = `/orgs/${ORG}/logs`;
const KEY = '0190a1e5-0000-7000-8000-0000000000b1';
const TEAM = '0190a1b2-0000-7000-8000-00000000d003';
const PROJECT = '0190a1c3-0000-7000-8000-00000000d004';
const LONG = 'a-local-server/' + 'quantised-and-fine-tuned-'.repeat(4);
const NOW = new Date('2026-12-31T23:30:00Z');
const FACETS: FacetsView = { models: [], keys: [], teams: [], projects: [], failed: false, view: 'scope' };
const PRICED = { requests: 44n, pricedRequests: 2n, noPriceRequests: 42n, costUsd: '3.00' };

const ALL = [
  {
    dimension: UsageDimension.MODEL,
    rows: [
      { id: 'm1', name: 'gpt', totals: { requests: 2n, pricedRequests: 2n, costUsd: '3.00', estimatedRequests: 1n, estimatedCostUsd: '1.00' } },
      { id: 'm2', name: 'local', totals: { requests: 42n, noPriceRequests: 42n } },
    ],
  },
  { dimension: UsageDimension.API_KEY, rows: [{ id: KEY, name: 'seeded-bot', keyPrefix: 'pgs_9z', totals: PRICED }] },
  { dimension: UsageDimension.TEAM, rows: [{ id: TEAM, name: 'Team one', totals: PRICED }] },
  { dimension: UsageDimension.PROJECT, rows: [{ id: PROJECT, name: 'Project one', totals: PRICED }] },
  { dimension: UsageDimension.PRINCIPAL, rows: [{ id: 'prn:user', name: 'spend-bot', totals: PRICED }], other: PRICED },
];

type AnswerInput = NonNullable<Parameters<typeof answer>[0]>;

function load(input: AnswerInput = {}, raw: RawQuery = {}): UsageLoad {
  const parsed = parseUsageQuery(raw, NOW);
  if (!parsed.ok) throw new Error(parsed.message);
  const { range } = parsed;
  const report = reportView(answer({ totals: PRICED, series: [point(range.since.toISOString(), PRICED)], breakdowns: ALL, ...input }), range);
  return { kind: 'ok', query: parsed.query, facets: FACETS, range, scope: { kind: 'organization', orgId: 'x' }, report };
}

async function show(value: UsageLoad): Promise<ReturnType<typeof render>> {
  if (value.kind === 'unavailable' || value.kind === 'page-error') throw new Error('the frame does not show this load');
  const frame = await UsageFrame({
    load: value,
    path: PATH,
    page: 'spend',
    children: (report, range) => <SpendBody report={report} range={range} links={reportLinks(report, { kind: 'organization', orgId: ORG }, value.query, range)} />,
  });
  return render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {frame}
    </ZoneProvider>,
  );
}

const region = (name: string): HTMLElement => screen.getByRole('region', { name });
const regionNames = (): (string | null)[] => screen.queryAllByRole('region').map((element) => document.getElementById(element.getAttribute('aria-labelledby') ?? '')?.textContent ?? null);
/** The text of one stat card: label, value and note. */
const card = (label: string): string => screen.getAllByText(label)[0]?.parentElement?.textContent ?? '';
const rowsOf = (name: string): (string | null)[][] =>
  [...within(region(name)).getByRole('table', { name }).querySelectorAll('tbody tr')].map((row) => [...row.querySelectorAll('th, td')].map((cell) => cell.textContent));

describe('the stat cards', () => {
  it('show the sum beside the requests with no price, and the average of the priced requests', async () => {
    await show(load());
    expect(card('Spend')).toContain('$3.00');
    expect(card('Spend')).toContain('42 requests have no price');
    expect(card('Average for each priced request')).toContain('$1.50');
    expect(card('Requests with no price')).toContain('42');
    expect(card('Spend from estimates')).toContain('$0.00');
  });

  it('has no value and the note "No price" when no request is priced', async () => {
    const view = await show(load({ totals: { requests: 5n, noPriceRequests: 5n }, series: [], breakdowns: [] }));
    expect(card('Spend')).toContain('No value');
    expect(card('Spend')).toContain('No price');
    expect(card('Average for each priced request')).toContain('No value');
    expect(card('Spend from estimates')).toContain('No value');
    expect(view.container.textContent).not.toContain('$0');
  });

  it('shows the spend from estimates', async () => {
    await show(load({ totals: { ...PRICED, estimatedRequests: 1n, estimatedCostUsd: '0.004' } }));
    expect(card('Spend from estimates')).toContain('< $0.01');
  });

  it('has no estimate value when the estimated requests have no price', async () => {
    await show(load({ totals: { ...PRICED, estimatedRequests: 1n } }));
    expect(card('Spend from estimates')).toContain('No value');
  });
});

describe('the tables', () => {
  it('has the chart and the five tables for an administrator', async () => {
    await show(load());
    expect(regionNames()).toEqual(['Spend', 'By model', 'By API key', 'By team', 'By project', 'By user']);
    for (const name of ['By model', 'By API key', 'By team', 'By project', 'By user']) {
      expect(within(region(name)).getByRole('columnheader', { name: 'No price' })).toBeTruthy();
      expect(within(region(name)).getByRole('columnheader', { name: 'Spend' })).toBeTruthy();
    }
    expect(within(region('By API key')).getByText('pgs_9z')).toBeTruthy();
    expect(within(region('By API key')).getByRole('columnheader', { name: 'Service account' })).toBeTruthy();
  });

  it('has a priced row beside a row with no price', async () => {
    await show(load());
    expect(rowsOf('By model')).toEqual([
      ['gpt', '$3.00est.', '2', '0'],
      ['local', 'No price', '42', '42'],
    ]);
  });

  it('marks an estimate in a spend cell', async () => {
    await show(load());
    expect(within(region('By model')).getByText('est.').getAttribute('title')).toBe('A part of this value is an estimate.');
  });

  it.each([
    ['the estimated requests have no price', undefined],
    ['the estimated part is 0', '0'],
  ])('has no "est." mark when %s', async (_name, estimatedCostUsd) => {
    const totals = { requests: 2n, pricedRequests: 1n, noPriceRequests: 1n, costUsd: '3.00', estimatedRequests: 1n, ...(estimatedCostUsd === undefined ? {} : { estimatedCostUsd }) };
    await show(load({ breakdowns: [{ dimension: UsageDimension.API_KEY, rows: [{ id: 'k', name: 'mixed-bot', totals }] }] }));
    expect(within(region('By API key')).getByText('$3.00')).toBeTruthy();
    expect(within(region('By API key')).queryByText('est.')).toBeNull();
  });

  it('shows a stored price of 0 as $0.00', async () => {
    await show(load({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'f', name: 'free', totals: { requests: 1n, pricedRequests: 1n, costUsd: '0' } }] }] }));
    expect(rowsOf('By model')).toEqual([['free', '$0.00', '1', '0']]);
  });

  it('shows a cost below one cent as "< $0.01"', async () => {
    await show(load({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'f', name: 'tiny', totals: { requests: 1n, pricedRequests: 1n, costUsd: '0.004' } }] }] }));
    expect(rowsOf('By model')).toEqual([['tiny', '< $0.01', '1', '0']]);
  });

  it('puts the row Other last', async () => {
    await show(load());
    expect(rowsOf('By user').map((row) => row[0])).toEqual(['spend-botservice account', 'Other']);
  });
});

describe('the chart', () => {
  const values = (): (string | null | undefined)[] => [...within(region('Spend')).getByRole('table', { name: 'Spend' }).querySelectorAll('tbody tr')].map((row) => row.lastElementChild?.textContent);

  it('has the price of a priced bucket, no value for a bucket with no price, and 0 for an empty one', async () => {
    const since = Date.parse('2026-12-25T00:00:00Z');
    const day = (index: number) => new Date(since + index * 86_400_000).toISOString();
    await show(load({ series: [point(day(0), PRICED), point(day(1), { requests: 3n, noPriceRequests: 3n })] }));
    expect(values()).toEqual(['$3.00', 'No value', '$0.00', '$0.00', '$0.00', '$0.00', '$0.00']);
  });

  it('shows "No price" and no $0 bar when no request of the period has a price', async () => {
    const view = await show(load({ totals: { requests: 5n, noPriceRequests: 5n }, series: [], breakdowns: [] }));
    expect(within(region('Spend')).getByRole('heading', { name: 'No price' })).toBeTruthy();
    expect(view.container.textContent).not.toContain('$0');
  });

  // A refused request has no tokens: it has no price and it is not a request with no price.
  const REFUSED = { requests: 5n, refused: 5n };

  it('has 0 for a bucket where no request used tokens, when the period has a price', async () => {
    const since = Date.parse('2026-12-25T00:00:00Z');
    const day = (index: number) => new Date(since + index * 86_400_000).toISOString();
    await show(load({ series: [point(day(0), PRICED), point(day(1), REFUSED)] }));
    expect(values()).toEqual(['$3.00', '$0.00', '$0.00', '$0.00', '$0.00', '$0.00', '$0.00']);
  });

  it('has no value, as the card has none, when no request of the period used tokens', async () => {
    const view = await show(load({ totals: REFUSED, series: [], breakdowns: [] }));
    expect(card('Spend')).toContain('No value');
    expect(within(region('Spend')).getByRole('heading', { name: 'No data' })).toBeTruthy();
    expect(view.container.textContent).not.toContain('$0');
  });

  it('says that the last day is not complete', async () => {
    await show(load());
    expect(within(region('Spend')).getByText('The last day is not complete.')).toBeTruthy();
  });
});

describe('the lines of the choice "Calls"', () => {
  it.each([
    ['system', 'The operator pays for these calls.'],
    ['all', 'System calls have no price and are not in the sum.'],
  ])('has the Spend text of the choice %s', async (calls, text) => {
    await show(load({}, { calls }));
    expect(screen.getByTestId('calls-line').textContent).toBe(text);
  });
});

describe('the own view', () => {
  const own = () => load({ visibility: UsageVisibility.OWN });

  it('has the member line, the cards, the chart and only the table by model', async () => {
    await show(own());
    expect(screen.getByText('You see your own calls. Calls of API keys are not included.')).toBeTruthy();
    expect(regionNames()).toEqual(['Spend', 'By model']);
    expect(screen.queryByText('spend-bot')).toBeNull();
    expect(screen.queryByText('seeded-bot')).toBeNull();
  });

  it('has no axe violation', async () => {
    const view = await show(own());
    await expectNoAxeViolations(view.container);
  });
});

describe('a failed report', () => {
  it('has the heading of the Spend page, and no word about usage requests', async () => {
    const error = { presentation: 'generic', correlationId: 'c-1', transport: { kind: 'grpc', code: 13, codeName: 'Internal' } } as unknown as PaigasusError;
    await show({ kind: 'section-error', query: parseUsageQuery({}, NOW).query, facets: FACETS, error });
    expect(screen.getByRole('heading', { name: 'Spend is not available' })).toBeTruthy();
    expect(screen.getByText('The request failed. Try again.')).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Usage is not available' })).toBeNull();
  });
});

describe('axe', () => {
  it('has no violation for the administrator view', async () => {
    const view = await show(load());
    await expectNoAxeViolations(view.container);
  });
});

describe('the links to the requests', () => {
  const link = (name: string, text: string): HTMLAnchorElement => within(region(name)).getByRole('link', { name: text });

  it('links the name of a model, key, team and project row, with no prefetch', async () => {
    await show(load());
    const at = '1798761600';
    for (const [name, text, query] of [
      ['By model', 'gpt', `model=gpt&at=${at}`],
      ['By API key', 'seeded-bot', `key=${KEY}&at=${at}`],
      ['By team', 'Team one', `team=${TEAM}&at=${at}`],
      ['By project', 'Project one', `project=${PROJECT}&at=${at}`],
    ] as const) {
      expect(link(name, text).getAttribute('href')).toBe(`${LOGS}?${query}`);
      expect(link(name, text).getAttribute('data-prefetch')).toBe('false');
    }
  });

  it('gives no link in the table by user', async () => {
    await show(load());
    expect(within(region('By user')).getByText('spend-bot')).toBeTruthy();
    expect(within(region('By user')).queryByRole('link')).toBeNull();
  });

  it('has a link to the requests with no price when there are such requests', async () => {
    await show(load());
    const noPrice = screen.getByRole('link', { name: 'Show the requests with no price' });
    expect(noPrice.getAttribute('href')).toBe(`${LOGS}?noprice=1&at=1798761600`);
    expect(noPrice.getAttribute('data-prefetch')).toBe('false');
    cleanup();
    await show(load({ totals: { requests: 2n, pricedRequests: 2n, costUsd: '3.00' } }));
    expect(screen.queryByRole('link', { name: 'Show the requests with no price' })).toBeNull();
  });

  it('cuts a long name on one line, with the whole name in the title', async () => {
    await show(load({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'm1', name: LONG, totals: PRICED }] }] }));
    const name = within(region('By model')).getByText(LONG);
    expect(name.getAttribute('title')).toBe(LONG);
    expect(name.className).toContain('truncate');
    for (const cell of within(region('By model')).getAllByRole('cell')) expect(cell.className).toContain('whitespace-nowrap');
  });
});
