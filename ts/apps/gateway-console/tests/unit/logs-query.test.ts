// SPDX-License-Identifier: Apache-2.0
//
// The URL of the logs page (SMA-1162). The anchor `at` keeps the range of an "Older" link.
import { describe, expect, it } from 'vitest';
import { logsHref, olderHref, parseLogsQuery, type ParsedLogsQuery } from '../../app/(console)/logs/query';
import type { RawQuery } from '../../app/(console)/usage/query';

const NOW = new Date('2026-12-31T10:20:00Z');
const PATH = '/gateway/orgs/o/logs';
const REQUEST = '0190a1e8-0000-7000-8000-000000000001';

const raw = (href: string): RawQuery => Object.fromEntries(new URL(href, 'https://console.test').searchParams);

function ok(parsed: ParsedLogsQuery): Extract<ParsedLogsQuery, { ok: true }> {
  if (!parsed.ok) throw new Error(parsed.message);
  return parsed;
}

describe('parseLogsQuery', () => {
  it('reads no query as the last 7 days with no filter', () => {
    const { query, range } = ok(parseLogsQuery({}, NOW));
    expect(query).toMatchObject({ filter: { result: null, noPrice: false, estimated: false, request: null }, at: null, pageToken: null, usage: { range: '7d', calls: 'user' } });
    expect(range.until.toISOString()).toBe('2027-01-01T00:00:00.000Z');
  });

  it('reads each filter', () => {
    const { query } = ok(parseLogsQuery({ result: 'refused', noprice: '1', estimated: '1', request: REQUEST, model: 'gpt', pageToken: 'Ab_-9' }, NOW));
    expect(query).toMatchObject({ filter: { result: 'refused', noPrice: true, estimated: true, request: REQUEST }, pageToken: 'Ab_-9', usage: { model: 'gpt' } });
  });

  it.each([
    ['the last 7 days after midnight', {}, '2027-01-01T00:05:00Z'],
    ['the last 24 hours after the hour', { range: '24h' }, '2026-12-31T11:20:00Z'],
  ])('keeps the range of an older link: %s', (_name, from, later) => {
    const first = ok(parseLogsQuery(from, NOW));
    const href = olderHref(PATH, first.query, first.range, 'tok');
    const second = ok(parseLogsQuery(raw(href), new Date(later)));
    expect([second.range.since, second.range.until]).toEqual([first.range.since, first.range.until]);
    expect(second.query.pageToken).toBe('tok');
  });

  it.each([['abc'], ['-1'], ['1.5'], [String(Date.parse('2026-12-31T00:00:01Z') / 1000)], [String(Date.parse('2027-01-03T00:00:00Z') / 1000)]])('refuses the anchor %s as a bad page link', (at) => {
    expect(parseLogsQuery({ at }, NOW)).toMatchObject({ ok: false, message: 'This page link is not valid any more.' });
  });

  // A second replica can have a clock that is a little behind the replica that made the link.
  it.each([
    ['the 24 hours preset', { range: '24h' }, '2026-12-31T10:00:00.100Z', '2026-12-31T09:59:59.900Z'],
    ['a day preset', {}, '2027-01-01T00:00:00.100Z', '2026-12-31T23:59:59.900Z'],
  ])('reads an older link of a replica that is one bucket ahead: %s', (_name, from, made, read) => {
    const first = ok(parseLogsQuery(from, new Date(made)));
    const second = ok(parseLogsQuery(raw(olderHref(PATH, first.query, first.range, 'tok')), new Date(read)));
    expect([second.range.since, second.range.until]).toEqual([first.range.since, first.range.until]);
  });

  it.each([
    ['the 24 hours preset', { range: '24h' }, '2026-12-31T12:00:00Z', '2026-12-31T13:00:00Z'],
    ['a day preset', {}, '2027-01-02T00:00:00Z', '2027-01-03T00:00:00Z'],
  ])('accepts an anchor at most one bucket after the current end: %s', (_name, from, last, tooLate) => {
    expect(parseLogsQuery({ ...from, at: String(Date.parse(last) / 1000) }, NOW)).toMatchObject({ ok: true });
    expect(parseLogsQuery({ ...from, at: String(Date.parse(tooLate) / 1000) }, NOW)).toMatchObject({ ok: false, message: 'This page link is not valid any more.' });
  });

  it('trims a request ID, and accepts upper case', () => {
    const { query } = ok(parseLogsQuery({ request: `  ${REQUEST.toUpperCase()} ` }, NOW));
    expect(query.filter.request).toBe(REQUEST.toUpperCase());
  });

  it('reads a request ID of spaces only as no request ID', () => {
    expect(ok(parseLogsQuery({ request: '   ' }, NOW)).query.filter.request).toBeNull();
  });

  it('names the request ID that is not valid, and keeps the typed text', () => {
    expect(parseLogsQuery({ request: ' abc ' }, NOW)).toMatchObject({
      ok: false,
      message: 'Enter a request ID in the form 00000000-0000-0000-0000-000000000000.',
      query: { filter: { request: 'abc' } },
    });
  });

  it('does not read the anchor of a custom range', () => {
    const { range } = ok(parseLogsQuery({ range: 'custom', from: '2026-12-01', to: '2026-12-02', at: 'abc' }, NOW));
    expect(range.until.toISOString()).toBe('2026-12-03T00:00:00.000Z');
  });

  it('refuses a page token that is not a token, as a bad page link', () => {
    for (const pageToken of ['a b', 'a'.repeat(257), 'x.y']) {
      expect(parseLogsQuery({ pageToken }, NOW)).toMatchObject({ ok: false, message: 'This page link is not valid any more.' });
    }
  });

  it.each([[{ result: 'failed' }], [{ noprice: 'yes' }], [{ estimated: '0' }], [{ result: ['refused', 'succeeded'] }]])('refuses a value that is not in the list: %o', (query) => {
    expect(parseLogsQuery(query, NOW)).toMatchObject({ ok: false, message: 'A value of the filter is not valid. Select a value from the list.' });
  });

  it('keeps the message of the usage filter, also with a bad page value', () => {
    expect(parseLogsQuery({ range: 'custom', pageToken: 'a b' }, NOW)).toMatchObject({ ok: false, message: 'Enter a start date and an end date.' });
  });

  it('does not read the team and the project of a node', () => {
    const { query } = ok(parseLogsQuery({ team: REQUEST, project: REQUEST }, NOW, { node: true }));
    expect([query.usage.team, query.usage.project]).toEqual([null, null]);
  });
});

describe('logsHref', () => {
  it('leaves out each default', () => {
    expect(logsHref(PATH, ok(parseLogsQuery({}, NOW)).query.usage)).toBe(PATH);
  });

  it('writes the filters, and drops the anchor and the token', () => {
    const { query } = ok(parseLogsQuery({ result: 'cancelled', noprice: '1', estimated: '1', request: REQUEST, calls: 'all', pageToken: 'tok' }, NOW));
    expect(logsHref(PATH, query.usage, query.filter)).toBe(`${PATH}?calls=all&result=cancelled&noprice=1&estimated=1&request=${REQUEST}`);
  });

  it('gives an older link of a custom range no anchor', () => {
    const first = ok(parseLogsQuery({ range: 'custom', from: '2026-12-01', to: '2026-12-02' }, NOW));
    expect(olderHref(PATH, first.query, first.range, 'tok')).toBe(`${PATH}?range=custom&from=2026-12-01&to=2026-12-02&pageToken=tok`);
  });
});
