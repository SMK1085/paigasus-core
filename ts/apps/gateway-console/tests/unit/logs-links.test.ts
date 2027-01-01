// SPDX-License-Identifier: Apache-2.0
//
// The links from the rows of the Usage and Spend tables to the Logs list (SMA-1164).
import { describe, expect, it } from 'vitest';
import { reportLinks } from '../../app/(console)/logs/links';
import { parseLogsQuery } from '../../app/(console)/logs/query';
import { parseUsageQuery, type RawQuery } from '../../app/(console)/usage/query';
import type { UsageScope } from '../../app/(console)/usage/lists';
import type { BreakdownRowView, ReportView, TotalsView } from '../../app/(console)/usage/view';

const ORG = '0190a100-0000-7000-8000-00000000d002';
const TEAM = '0190a1b2-0000-7000-8000-00000000d003';
const PROJECT = '0190a1c3-0000-7000-8000-00000000d004';
const KEY = '0190a1e5-0000-7000-8000-0000000000b1';
const ORG_PAGE: UsageScope = { kind: 'organization', orgId: ORG };
const ORG_LOGS = `/gateway/orgs/${ORG}/logs`;
const NOW = new Date('2026-12-31T10:20:00Z');

const totals = (partial: Partial<TotalsView> = {}): TotalsView => ({
  requests: 1,
  succeeded: 1,
  failed: 0,
  refused: 0,
  cancelled: 0,
  input: 0,
  output: 0,
  cacheRead: 0,
  cacheWrite: 0,
  tokens: 0,
  costUsd: null,
  estimatedCostUsd: null,
  priced: 0,
  noPrice: 0,
  estimated: 0,
  ...partial,
});

const row = (rowId: string, id: string, name: string, partial: Partial<BreakdownRowView> = {}): BreakdownRowView => ({
  rowId,
  id,
  name,
  keyPrefix: '',
  mark: null,
  other: false,
  totals: totals(),
  ...partial,
});

const report = (partial: Partial<ReportView> = {}): ReportView => ({
  visibility: 'scope',
  totals: totals(),
  points: [],
  breakdowns: {},
  loss: null,
  excludedSystem: 0,
  ...partial,
});

const model = row('0:m1', 'm1', 'gpt-5.5');

function linksOf(raw: RawQuery, value: ReportView, page: UsageScope = ORG_PAGE, now: Date = NOW) {
  const parsed = parseUsageQuery(raw, now, { node: page.kind !== 'organization' });
  if (!parsed.ok) throw new Error(parsed.message);
  return { links: reportLinks(value, page, parsed.query, parsed.range), parsed };
}

/** The query of a link, as the Logs page reads it. */
function rawOf(href: string): RawQuery {
  return Object.fromEntries(new URL(href, 'https://console.test').searchParams);
}

const until = (raw: RawQuery, at: Date, node = false): string => {
  const parsed = parseLogsQuery(raw, at, { node });
  if (!parsed.ok) throw new Error(parsed.message);
  return `${parsed.range.since.toISOString()} ${parsed.range.until.toISOString()}`;
};

describe('reportLinks', () => {
  it('a model row keeps the range, the calls and the other filters', () => {
    const { links } = linksOf({ range: '30d', calls: 'all', team: TEAM, project: PROJECT, key: KEY }, report({ breakdowns: { model: [model] } }));
    const href = links.rows.model?.[model.rowId] ?? '';
    expect(href.split('?')[0]).toBe(ORG_LOGS);
    expect(rawOf(href)).toEqual({ range: '30d', calls: 'all', team: TEAM, project: PROJECT, key: KEY, model: 'gpt-5.5', at: '1798761600' });
  });

  it('a key row, a team row and a project row set their filter', () => {
    const breakdowns = { key: [row('0:k', KEY, 'ci-bot')], team: [row('0:t', TEAM, 'Platform Team')], project: [row('0:p', PROJECT, 'Inference')] };
    const { links } = linksOf({}, report({ breakdowns }));
    expect(rawOf(links.rows.key?.['0:k'] ?? '')).toEqual({ key: KEY, at: '1798761600' });
    expect(rawOf(links.rows.team?.['0:t'] ?? '')).toEqual({ team: TEAM, at: '1798761600' });
    expect(rawOf(links.rows.project?.['0:p'] ?? '')).toEqual({ project: PROJECT, at: '1798761600' });
  });

  it('a link gives the range of the source page also after the hour and the day', () => {
    const later = new Date('2027-01-01T00:05:00Z');
    for (const raw of [{}, { range: '24h' }, { range: '90d' }, { range: 'custom', from: '2026-12-30', to: '2026-12-31' }]) {
      const { links, parsed } = linksOf(raw, report({ breakdowns: { model: [model] } }));
      const href = links.rows.model?.[model.rowId] ?? '';
      const source = `${parsed.range.since.toISOString()} ${parsed.range.until.toISOString()}`;
      expect(until(rawOf(href), NOW)).toBe(source);
      expect(until(rawOf(href), later)).toBe(source);
    }
    // The control: with no anchor, a preset moves after midnight.
    expect(until({ range: '24h' }, later)).not.toBe(until({ range: '24h' }, NOW));
  });

  it('a custom range has no anchor', () => {
    const { links } = linksOf({ range: 'custom', from: '2026-12-30', to: '2026-12-31' }, report({ breakdowns: { model: [model] } }));
    expect(rawOf(links.rows.model?.[model.rowId] ?? '')).toEqual({ range: 'custom', from: '2026-12-30', to: '2026-12-31', model: 'gpt-5.5' });
  });

  it('gives no link to a row that the list cannot filter', () => {
    const rows = [model, row('1:', '', 'Unknown model'), row('2:m2', 'm2', 'm'.repeat(129)), row('3:m3', 'm3', 'twice'), row('4:m4', 'm4', 'twice')];
    const breakdowns = {
      model: rows,
      key: [row('0:', '', 'No API key')],
      team: [row('0:', '', 'No team')],
      project: [row('0:', '', 'No project')],
      principal: [row('0:u', 'prn:pgs:iam:::principal/x', 'x@y.test')],
    };
    const { links } = linksOf({}, report({ breakdowns }));
    expect(Object.keys(links.rows.model ?? {})).toEqual([model.rowId]);
    expect(links.rows.key).toEqual({});
    expect(links.rows.team).toEqual({});
    expect(links.rows.project).toEqual({});
    expect(links.rows.principal).toBeUndefined();
  });

  // "Other" holds the models after the first ones. It can hold a second model with the name of a
  // visible row, and the list filters by the name. So the page cannot know that a link is exact.
  it('gives no model link when the table has the row "Other"', () => {
    const other = row('1:other', '', 'Other', { other: true });
    const breakdowns = { model: [model, other], key: [row('0:k', KEY, 'ci-bot'), other], team: [row('0:t', TEAM, 'T'), other], project: [row('0:p', PROJECT, 'P'), other] };
    const { links } = linksOf({}, report({ breakdowns }));
    expect(links.rows.model).toEqual({});
    // The other tables filter by an id, and one id is one row. "Other" holds other ids only.
    expect(Object.keys(links.rows.key ?? {})).toEqual(['0:k']);
    expect(Object.keys(links.rows.team ?? {})).toEqual(['0:t']);
    expect(Object.keys(links.rows.project ?? {})).toEqual(['0:p']);
  });

  it('links a model of the tool policy judge, which has no id', () => {
    const { links } = linksOf({ calls: 'system' }, report({ breakdowns: { model: [row('0:', '', 'judge-model')] } }));
    expect(rawOf(links.rows.model?.['0:'] ?? '')).toEqual({ calls: 'system', model: 'judge-model', at: '1798761600' });
  });

  it('a project row on a team page links to the logs of that project', () => {
    const page: UsageScope = { kind: 'team', orgId: ORG, teamId: TEAM };
    const { links } = linksOf({ model: 'gpt-5.5' }, report({ breakdowns: { project: [row('0:p', PROJECT, 'Inference')], model: [model] } }), page);
    expect(links.rows.project?.['0:p']).toBe(`/gateway/orgs/${ORG}/projects/${PROJECT}/logs?model=gpt-5.5&at=1798761600`);
    expect(links.rows.model?.[model.rowId]?.split('?')[0]).toBe(`/gateway/orgs/${ORG}/teams/${TEAM}/logs`);
    expect(links.noPrice).toBeNull();
  });

  it('the own view links the models only, and no person is in a URL', () => {
    const breakdowns = { model: [model], key: [row('0:k', KEY, 'ci-bot')], team: [row('0:t', TEAM, 'T')], project: [row('0:p', PROJECT, 'P')] };
    const { links } = linksOf({}, report({ visibility: 'own', breakdowns, totals: totals({ noPrice: 1 }) }));
    expect(Object.keys(links.rows)).toEqual(['model']);
    expect(rawOf(links.noPrice ?? '')).toEqual({ noprice: '1', at: '1798761600' });
  });

  it('the line of the requests with no price has a link only when there are such requests', () => {
    expect(linksOf({}, report()).links.noPrice).toBeNull();
    const { links } = linksOf({ range: '24h', model: 'gpt-5.5' }, report({ totals: totals({ noPrice: 2 }) }));
    expect(rawOf(links.noPrice ?? '')).toEqual({ range: '24h', model: 'gpt-5.5', noprice: '1', at: String(Date.parse('2026-12-31T11:00:00Z') / 1000) });
  });
});
