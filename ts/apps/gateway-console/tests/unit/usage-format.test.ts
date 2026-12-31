// SPDX-License-Identifier: Apache-2.0
//
// The texts of the usage numbers (SMA-1149). A missing price is never $0.
import { describe, expect, it } from 'vitest';
import { averageUsd, estimatedNote, formatCount, formatUsd, noPriceNote, spendText } from '../../app/(console)/usage/format';
import { reportView } from '../../app/(console)/usage/view';
import type { UsageRange } from '../../app/(console)/usage/query';
import { answer } from '../support/usage-answers';

const DAYS: UsageRange = { since: new Date('2026-12-28T00:00:00Z'), until: new Date('2027-01-01T00:00:00Z'), bucket: 'day', open: true };
const totalsOf = (partial: Parameters<typeof answer>[0]) => reportView(answer(partial), DAYS).totals;

describe('format', () => {
  it('groups a count', () => {
    expect(formatCount(12345)).toBe('12,345');
  });

  it.each([
    ['0', '$0.00'],
    ['0.004', '< $0.01'],
    ['0.01', '$0.01'],
    ['1234.5', '$1,234.50'],
    [null, null],
    ['x', null],
    ['', null],
  ])('formats %s', (value, text) => {
    expect(formatUsd(value)).toBe(text);
  });

  it('keeps a missing price as null, and never as zero', () => {
    const totals = totalsOf({ totals: { requests: 2n, noPriceRequests: 2n } });
    expect(totals.costUsd).toBeNull();
    expect(spendText(totals)).toBe('No price');
    expect(noPriceNote(totals)).toBe('No price');
    expect(averageUsd(totals)).toBeNull();
  });

  it('shows the sum beside the number of requests with no price', () => {
    const totals = totalsOf({ totals: { requests: 44n, pricedRequests: 2n, noPriceRequests: 42n, costUsd: '3.000000000000' } });
    expect([spendText(totals), noPriceNote(totals), averageUsd(totals)]).toEqual(['$3.00', '42 requests have no price', '$1.50']);
    expect(noPriceNote(totalsOf({ totals: { requests: 2n, pricedRequests: 1n, noPriceRequests: 1n } }))).toBe('1 request has no price');
  });

  it('shows a dash when nothing was used', () => {
    expect(spendText(totalsOf({}))).toBe('–');
    expect(noPriceNote(totalsOf({}))).toBeNull();
  });

  it.each([
    [{ requests: 100n, estimatedRequests: 12n }, '12% of the requests are estimated'],
    [{ requests: 1000n, estimatedRequests: 1n }, 'Less than 1% of the requests are estimated'],
    [{ requests: 5n }, null],
    [{}, null],
  ])('says the estimate of %o', (partial, text) => {
    expect(estimatedNote(totalsOf({ totals: partial }))).toBe(text);
  });
});
