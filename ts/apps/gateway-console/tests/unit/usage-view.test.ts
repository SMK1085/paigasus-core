// SPDX-License-Identifier: Apache-2.0
//
// The numbers of a usage report as the plain data of the pages (SMA-1149).
import { describe, expect, it } from 'vitest';
import { completePoints, reportView } from '../../app/(console)/usage/view';
import type { UsageRange } from '../../app/(console)/usage/query';
import { optionName, visibleName } from '../../app/(console)/usage/names';
import { answer, point, UsageDimension, UsageVisibility } from '../support/usage-answers';

const DAYS: UsageRange = { since: new Date('2026-12-28T00:00:00Z'), until: new Date('2027-01-01T00:00:00Z'), bucket: 'day', open: true };

describe('completePoints', () => {
  it('gives one point for each bucket, also with a cut series', () => {
    const points = completePoints(
      [
        point('2026-12-29T00:00:00Z', { requests: 3n }),
        point('2026-12-31T05:00:00Z', { requests: 2n }),
        point('2026-12-31T00:00:00Z', { requests: 1n }),
        point('2027-01-01T00:00:00Z', { requests: 9n }),
      ],
      DAYS,
    );
    expect(points.map((p) => [p.at, p.totals.requests])).toEqual([
      ['2026-12-28T00:00:00.000Z', 0],
      ['2026-12-29T00:00:00.000Z', 3],
      ['2026-12-30T00:00:00.000Z', 0],
      ['2026-12-31T00:00:00.000Z', 3],
    ]);
  });

  it('gives empty buckets for an empty series', () => {
    expect(completePoints([], DAYS)).toHaveLength(4);
  });

  it('adds the money of two points of one bucket exactly', () => {
    const points = completePoints([point('2026-12-28T01:00:00Z', { costUsd: '0.100000000001' }), point('2026-12-28T02:00:00Z', { costUsd: '0.2' })], DAYS);
    expect(points[0]?.totals.costUsd).toBe('0.300000000001');
    expect(points[1]?.totals.costUsd).toBeNull();
  });

  it('gives hour buckets for an hour range', () => {
    const range: UsageRange = { since: new Date('2026-12-31T00:00:00Z'), until: new Date('2026-12-31T03:00:00Z'), bucket: 'hour', open: false };
    expect(completePoints([point('2026-12-31T01:30:00Z', { requests: 4n })], range).map((p) => p.totals.requests)).toEqual([0, 4, 0]);
  });
});

describe('reportView', () => {
  it('turns the numbers into numbers, and failed is the sum of both errors', () => {
    const view = reportView(answer({ totals: { requests: 10n, upstreamErrors: 2n, gatewayErrors: 1n, inputTokens: 1n, outputTokens: 2n, cacheReadTokens: 3n, cacheWriteTokens: 4n } }), DAYS);
    expect(view.totals).toMatchObject({ requests: 10, failed: 3, tokens: 10, costUsd: null, estimatedCostUsd: null });
    expect(view.visibility).toBe('scope');
    expect(view.excludedSystem).toBe(0);
  });

  it('treats an unknown visibility as the own view', () => {
    expect(reportView(answer({ visibility: UsageVisibility.UNSPECIFIED }), DAYS).visibility).toBe('own');
  });

  it('adds Other last, and keeps two rows with one name', () => {
    const rows =
      reportView(
        answer({
          breakdowns: [
            {
              dimension: UsageDimension.MODEL,
              rows: [
                { id: 'a', name: 'gpt' },
                { id: 'b', name: 'gpt' },
                { id: '', name: '' },
              ],
              other: { requests: 4n },
            },
          ],
        }),
        DAYS,
      ).breakdowns.model ?? [];
    expect(rows.map((row) => [row.rowId, row.name, row.other])).toEqual([
      ['0:a', 'gpt', false],
      ['1:b', 'gpt', false],
      ['2:', 'Unknown model', false],
      ['3:other', 'Other', true],
    ]);
  });

  it('keeps the order of the gateway: a row with no price stays after a row with a cost of 0', () => {
    const rows =
      reportView(
        answer({
          breakdowns: [
            {
              dimension: UsageDimension.MODEL,
              rows: [
                { id: 'free', name: 'free', totals: { requests: 1n, pricedRequests: 1n, costUsd: '0' } },
                { id: 'unpriced', name: 'unpriced', totals: { requests: 50n, noPriceRequests: 50n } },
              ],
            },
          ],
        }),
        DAYS,
      ).breakdowns.model ?? [];
    expect(rows.map((row) => [row.name, row.totals.costUsd])).toEqual([
      ['free', '0'],
      ['unpriced', null],
    ]);
  });

  it('shows the name of a model row that has no id', () => {
    const view = reportView(
      answer({
        breakdowns: [
          { dimension: UsageDimension.MODEL, rows: [{ id: '', name: 'judge-model' }] },
          { dimension: UsageDimension.TEAM, rows: [{ id: '', name: 'ignored' }] },
        ],
      }),
      DAYS,
    );
    expect(view.breakdowns.model?.map((row) => row.name)).toEqual(['judge-model']);
    expect(view.breakdowns.team?.map((row) => row.name)).toEqual(['No team']);
  });

  // SMA-1172. The name of a key comes from its principal, and a judge record has none.
  it('a key with no account name shows its prefix', () => {
    const view = reportView(
      answer({
        breakdowns: [
          {
            dimension: UsageDimension.API_KEY,
            rows: [
              { id: 'k1', name: '', keyPrefix: 'pgs_1a2b' },
              { id: 'k2', name: '' },
              { id: '', name: '', keyPrefix: 'pgs_3c4d' },
            ],
          },
          { dimension: UsageDimension.TEAM, rows: [{ id: 't1', keyPrefix: 'pgs_5e6f' }] },
        ],
      }),
      DAYS,
    );
    expect(view.breakdowns.key?.map((row) => [row.name, row.keyPrefix, row.mark])).toEqual([
      ['pgs_1a2b', 'pgs_1a2b', null],
      ['k2', '', null],
      ['No API key', 'pgs_3c4d', null],
    ]);
    expect(view.breakdowns.team?.map((row) => row.name)).toEqual(['t1']);
  });

  it('names a row with no id and a row with no name, and marks a service account', () => {
    const view = reportView(
      answer({
        breakdowns: [
          { dimension: UsageDimension.API_KEY, rows: [{ id: '' }] },
          { dimension: UsageDimension.TEAM, rows: [{ id: '' }, { id: 't1' }] },
          { dimension: UsageDimension.PROJECT, rows: [{ id: '' }] },
          {
            dimension: UsageDimension.PRINCIPAL,
            rows: [{ id: 'prn:bot', name: 'seeded-bot' }, { id: 'prn:user' }, { id: '' }],
          },
        ],
      }),
      DAYS,
    );
    expect(view.breakdowns.key?.map((row) => row.name)).toEqual(['No API key']);
    expect(view.breakdowns.team?.map((row) => row.name)).toEqual(['No team', 't1']);
    expect(view.breakdowns.project?.map((row) => row.name)).toEqual(['No project']);
    expect(view.breakdowns.principal?.map((row) => [row.name, row.mark])).toEqual([
      ['seeded-bot', 'service account'],
      ['prn:user', null],
      ['No user', null],
    ]);
    expect(view.breakdowns.model).toBeUndefined();
  });

  it.each([
    [{ someMissing: true, records: 120n }, 'About 120 requests are missing in this period, because the usage store was not available.'],
    [{ someMissing: true, records: 1n }, 'About 1 request is missing in this period, because the usage store was not available.'],
    [{ someMissing: true }, 'Some requests can be missing.'],
    [{ someMissing: false }, null],
  ])('says the loss %o', (losses, text) => {
    expect(reportView(answer({ losses }), DAYS).loss).toBe(text);
  });
});

describe('the names', () => {
  it('makes hidden characters visible', () => {
    expect(visibleName('a\u202Eb\u200B')).toBe('a[U+202E]b[U+200B]');
    expect(visibleName('a\u0000b\uFEFF')).toBe('a[U+0000]b[U+FEFF]');
    expect(visibleName('<img src=x>')).toBe('<img src=x>');
    expect(optionName('x'.repeat(300))).toHaveLength(80);
    expect(optionName('short')).toBe('short');
  });
});
