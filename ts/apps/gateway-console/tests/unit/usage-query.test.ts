// SPDX-License-Identifier: Apache-2.0
//
// The range and the filters of the usage pages (SMA-1149). All bounds are UTC, so the tests run with
// the zone of New York.
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { parseUsageQuery, usageHref, type RawQuery } from '../../app/(console)/usage/query';

const NOW = new Date('2026-12-31T23:30:00Z');
const INVALID = 'A value of the filter is not valid. Select a value from the list.';

const rangeOf = (raw: RawQuery, now = NOW) => {
  const parsed = parseUsageQuery(raw, now);
  if (!parsed.ok) throw new Error(parsed.message);
  const { since, until, bucket, open } = parsed.range;
  return [since.toISOString(), until.toISOString(), bucket, open];
};

beforeAll(() => {
  vi.stubEnv('TZ', 'America/New_York');
});
afterAll(() => {
  vi.unstubAllEnvs();
});

describe('parseUsageQuery', () => {
  it('runs in the zone of New York, so a local getter would fail', () => {
    expect(new Date(NOW).getHours()).toBe(18);
  });

  it('uses 7 UTC days with today by default', () => {
    expect(rangeOf({})).toEqual(['2026-12-25T00:00:00.000Z', '2027-01-01T00:00:00.000Z', 'day', true]);
  });

  it('uses 24 UTC hours with the current one', () => {
    expect(rangeOf({ range: '24h' })).toEqual(['2026-12-31T00:00:00.000Z', '2027-01-01T00:00:00.000Z', 'hour', true]);
    expect(rangeOf({ range: '24h' }, new Date('2026-12-31T10:00:00Z'))).toEqual(['2026-12-30T11:00:00.000Z', '2026-12-31T11:00:00.000Z', 'hour', true]);
  });

  it.each([
    ['30d', '2026-12-02T00:00:00.000Z'],
    ['90d', '2026-10-03T00:00:00.000Z'],
  ])('counts %s back from the end of today', (range, since) => {
    expect(rangeOf({ range })).toEqual([since, '2027-01-01T00:00:00.000Z', 'day', true]);
  });

  it('includes both dates of a custom range, and uses hours up to 48 hours', () => {
    expect(rangeOf({ range: 'custom', from: '2026-12-01', to: '2026-12-02' })).toEqual(['2026-12-01T00:00:00.000Z', '2026-12-03T00:00:00.000Z', 'hour', false]);
    expect(rangeOf({ range: 'custom', from: '2026-12-01', to: '2026-12-03' })[2]).toBe('day');
  });

  it('marks a custom range that ends today or later as open', () => {
    expect(rangeOf({ range: 'custom', from: '2026-12-30', to: '2026-12-31' })[3]).toBe(true);
  });

  it('ignores from and to with a preset', () => {
    expect(parseUsageQuery({ from: 'x', to: 'y' }, NOW)).toMatchObject({ ok: true, query: { from: '', to: '' } });
  });

  it.each([
    [{ range: 'custom' }, 'Enter a start date and an end date.'],
    [{ range: 'custom', from: '2026-02-30', to: '2026-03-01' }, 'Enter dates such as 2026-12-31.'],
    [{ range: 'custom', from: '26-02-01', to: '2026-03-01' }, 'Enter dates such as 2026-12-31.'],
    [{ range: 'custom', from: '2026-03-02', to: '2026-03-01' }, 'The start date must not be after the end date.'],
    [{ range: 'custom', from: '2025-01-01', to: '2026-01-02' }, 'Select at most 366 days.'],
    [{ team: 'acme' }, INVALID],
    [{ project: 'x' }, INVALID],
    [{ key: 'x' }, INVALID],
    [{ range: '1y' }, INVALID],
    [{ calls: 'judge' }, INVALID],
    [{ calls: ['user', 'all'] }, INVALID],
    [{ model: 'x'.repeat(257) }, INVALID],
  ])('refuses %o', (raw, message) => {
    expect(parseUsageQuery(raw, NOW)).toMatchObject({ ok: false, message });
  });

  it('keeps the typed dates of a refused range, cut to 32 characters, and defaults the refused filters', () => {
    expect(parseUsageQuery({ range: 'custom', from: 'a'.repeat(40), to: '2026-01-01', team: 'acme' }, NOW)).toMatchObject({
      ok: false,
      query: { range: 'custom', from: 'a'.repeat(32), to: '2026-01-01', team: null, calls: 'user' },
    });
  });

  it('accepts 366 days, the leap day included', () => {
    expect(parseUsageQuery({ range: 'custom', from: '2028-01-01', to: '2028-12-31' }, NOW).ok).toBe(true);
  });

  it('reads an empty value as no filter, and keeps 128 characters of a model', () => {
    expect(parseUsageQuery({ team: '', project: '', key: '', model: '' }, NOW)).toMatchObject({ ok: true, query: { team: null, project: null, key: null, model: null } });
    expect(parseUsageQuery({ model: 'x'.repeat(128) }, NOW)).toMatchObject({ ok: true, query: { model: 'x'.repeat(128) } });
    // The gateway refuses more than 128 bytes (SMA-1162).
    expect(parseUsageQuery({ model: 'x'.repeat(129) }, NOW).ok).toBe(false);
  });

  it('does not read team and project on a node page', () => {
    expect(parseUsageQuery({ team: 'x', project: 'y' }, NOW, { node: true })).toMatchObject({ ok: true, query: { team: null, project: null } });
  });
});

describe('usageHref', () => {
  it('keeps each filter in a link, and leaves out the defaults', () => {
    const parsed = parseUsageQuery({ model: 'a b&c=d', calls: 'all' }, NOW);
    expect(new URL(usageHref('/u', parsed.query, { calls: 'system' }), 'https://x.test').searchParams.toString()).toBe('calls=system&model=a+b%26c%3Dd');
    expect(usageHref('/u', parseUsageQuery({}, NOW).query)).toBe('/u');
  });

  it('keeps the dates of a custom range', () => {
    const parsed = parseUsageQuery({ range: 'custom', from: '2026-12-01', to: '2026-12-02' }, NOW);
    expect(usageHref('/u', parsed.query)).toBe('/u?range=custom&from=2026-12-01&to=2026-12-02');
  });
});
