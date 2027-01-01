// SPDX-License-Identifier: Apache-2.0
//
// One record of ListUsageRecords as the plain row of the table (SMA-1162). A missing price is never $0.
import { describe, expect, it } from 'vitest';
import { CostStatus, UsageKind, UsageOutcome, UsageSource } from '@paigasus/sdk/usage/types';
import { costView, formatDuration, inputTokens, logRow } from '../../app/(console)/logs/view';
import { usageRecord } from '../support/usage-answers';

const SCOPE = { kind: 'organization', orgId: '0190a1a1-0000-7000-8000-0000000000a1' } as const;
const NO_EMAILS: ReadonlyMap<string, string> = new Map();
const PERSON = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e5';
const person = { principalPrn: PERSON, principalName: '', apiKeyId: '', keyPrefix: '' };
const row = (partial: Parameters<typeof usageRecord>[0] = {}, visibility: 'scope' | 'own' = 'scope', emails = NO_EMAILS) => logRow(usageRecord(partial), visibility, emails, SCOPE);

describe('the link of a row', () => {
  it('goes to the record in the scope of the list', () => {
    expect(row().href).toBe(`/gateway/orgs/${SCOPE.orgId}/logs/${usageRecord().id}`);
    const team = { kind: 'team', orgId: SCOPE.orgId, teamId: '0190a1b2-0000-7000-8000-0000000000e2' } as const;
    expect(logRow(usageRecord(), 'scope', NO_EMAILS, team).href).toBe(`/gateway/orgs/${SCOPE.orgId}/teams/${team.teamId}/logs/${usageRecord().id}`);
  });
});

describe('costView', () => {
  it.each([
    ['a record with no price', { costStatus: CostStatus.NO_PRICE, costUsd: undefined }, 'No price'],
    ['a record with no tokens', { costStatus: CostStatus.NO_TOKENS, costUsd: undefined }, '–'],
    ['a priced record with no cost text', { costUsd: undefined }, '–'],
    ['an unknown status', { costStatus: CostStatus.UNSPECIFIED }, '–'],
  ])('shows no amount for %s', (_name, partial, text) => {
    expect(costView(usageRecord(partial)).text).toBe(text);
    expect(costView(usageRecord(partial)).text).not.toContain('$0');
  });

  it('shows $0.00 for a priced record of zero cost, and < $0.01 below one cent', () => {
    expect(costView(usageRecord({ costUsd: '0' })).text).toBe('$0.00');
    expect(costView(usageRecord({ costUsd: '0.000012' })).text).toBe('< $0.01');
    expect(costView(usageRecord({ costUsd: '1234.5' })).text).toBe('$1,234.50');
  });

  it('marks the cost of an estimate, and not a cost with no price', () => {
    expect(costView(usageRecord({ usageSource: UsageSource.ESTIMATED })).estimated).toBe(true);
    expect(costView(usageRecord({ usageSource: UsageSource.ESTIMATED, costStatus: CostStatus.NO_PRICE, costUsd: undefined })).estimated).toBe(false);
    expect(costView(usageRecord()).estimated).toBe(false);
  });
});

describe('inputTokens', () => {
  it('includes the cache tokens', () => {
    expect(inputTokens(usageRecord({ inputTokens: 100n, cacheReadTokens: 20n, cacheWriteTokens: 3n }))).toBe(123);
  });

  it('is null and not 0 when the vendor gave no number', () => {
    expect(inputTokens(usageRecord({ inputTokens: undefined }))).toBeNull();
  });
});

describe('formatDuration', () => {
  it.each([
    [0, '0 ms'],
    [850, '850 ms'],
    [1000, '1.0 s'],
    [12_400, '12.4 s'],
    [59_999, '59.9 s'],
    [125_000, '2 min 5 s'],
  ])('formats %i ms', (ms, text) => {
    expect(formatDuration(ms)).toBe(text);
  });
});

describe('logRow', () => {
  it('gives plain data: the time as ISO text, the tokens and the duration as numbers, no PRN', () => {
    const got = row({ durationMs: 850n });
    expect(got).toMatchObject({
      at: '2026-12-31T10:00:05.000Z',
      result: 'succeeded',
      httpStatus: null,
      model: 'gpt',
      system: false,
      inputTokens: 100,
      outputTokens: 40,
      estimated: false,
      durationMs: 850,
    });
    expect(JSON.stringify(got)).not.toContain('prn:');
  });

  it.each([
    [UsageOutcome.UPSTREAM_ERROR, 'upstream-error'],
    [UsageOutcome.GATEWAY_ERROR, 'gateway-error'],
    [UsageOutcome.CANCELLED, 'cancelled'],
    [UsageOutcome.REFUSED, 'refused'],
    [UsageOutcome.UNSPECIFIED, 'unknown'],
    [99 as UsageOutcome, 'unknown'],
  ])('names the outcome %i', (outcome, result) => {
    expect(row({ outcome }).result).toBe(result);
  });

  it('keeps the HTTP status of an error only', () => {
    expect(row({ outcome: UsageOutcome.UPSTREAM_ERROR, httpStatus: 502 }).httpStatus).toBe(502);
    expect(row({ outcome: UsageOutcome.SUCCEEDED, httpStatus: 200 }).httpStatus).toBeNull();
  });

  it('marks a judge call as system, with the judge as the caller', () => {
    expect(row({ kind: UsageKind.JUDGE })).toMatchObject({ system: true, caller: { name: 'Tool policy judge', keyPrefix: null } });
  });

  it('shows a service account with its name and prefix', () => {
    expect(row().caller).toEqual({ name: 'ci-bot', keyPrefix: 'pgs_1a2b' });
  });

  it('shows the e-mail address of a person, and the PRN when it is not known', () => {
    expect(row(person, 'scope', new Map([[PERSON, 'ada@example.test']])).caller).toEqual({ name: 'ada@example.test', keyPrefix: null });
    expect(row(person).caller).toEqual({ name: PERSON, keyPrefix: null });
  });

  it('has no caller in the own view', () => {
    expect(row({}, 'own').caller).toBeNull();
    expect(JSON.stringify(row(person, 'own', new Map([[PERSON, 'ada@example.test']])))).not.toContain('ada@');
  });

  it('gives the project as the place, then the team, then null', () => {
    expect(row({ teamId: 't', teamName: 'Team', projectId: 'p', projectName: 'Project' }).place).toBe('Project');
    expect(row({ teamId: 't', teamName: 'Team' }).place).toBe('Team');
    expect(row({ projectId: 'p' }).place).toBe('p');
    expect(row().place).toBeNull();
  });
});
