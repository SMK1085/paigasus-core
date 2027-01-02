// SPDX-License-Identifier: Apache-2.0
//
// One record of GetUsageRecord as the cards of the record page (SMA-1163). Each field of the message is
// on the page.
import { describe, expect, it } from 'vitest';
import { CostStatus, UsageKind, UsageOutcome, UsageSource, UsageVisibility } from '@paigasus/sdk/usage/types';
import type { GetUsageRecordResponse, UsageRecord } from '@paigasus/sdk/usage';
import { recordView, type RecordView } from '../../app/(console)/logs/record-view';
import { usageRecord } from '../support/usage-answers';

const ORG = '0190a1a1-0000-7000-8000-0000000000a1';
const TEAM = '0190a1b2-0000-7000-8000-0000000000e2';
const SCOPE = { kind: 'organization', orgId: ORG } as const;
const PERSON = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e5';
const ID = '0190a1e6-0000-7000-8000-000000000009';
const PARENT = '0190a1e6-0000-7000-8000-000000000008';
const NO_EMAILS: ReadonlyMap<string, string> = new Map();

const FULL: Partial<UsageRecord> = {
  id: ID,
  occurredAt: { seconds: BigInt(Date.parse('2026-12-31T10:00:05Z') / 1000), nanos: 123_000_000 } as never,
  kind: UsageKind.MODEL,
  parentId: PARENT,
  orgId: ORG,
  teamId: TEAM,
  projectId: '0190a1c3-0000-7000-8000-0000000000f2',
  principalPrn: PERSON,
  apiKeyId: '0190a1e5-0000-7000-8000-0000000000b1',
  endpoint: 'chat_completions',
  stream: true,
  modelName: 'gpt-x',
  modelId: '0190a1d1-0000-7000-8000-0000000000d1',
  modelCredentialId: '0190a1d2-0000-7000-8000-0000000000d2',
  credentialGeneration: 7n,
  provider: 'openai',
  vendorModel: 'gpt-5.5-2026',
  outcome: UsageOutcome.UPSTREAM_ERROR,
  httpStatus: 502,
  errorCode: 'an-error-code',
  usageSource: UsageSource.ESTIMATED,
  usageAsked: true,
  inputTokens: 1_000n,
  outputTokens: 200n,
  cacheReadTokens: 300n,
  cacheWriteTokens: 400n,
  priceInput: '2.50',
  priceOutput: '10.00',
  priceCacheRead: '0.25',
  priceCacheWrite: '3.75',
  costUsd: '0.012345',
  costStatus: CostStatus.PRICED,
  durationMs: 12_400n,
  firstByteMs: 850n,
  requestId: '0190a1e8-0000-7000-8000-0000000000e8',
  correlationId: '0190a1e9-0000-7000-8000-0000000000e9',
  teamName: 'Platform Team',
  projectName: 'Inference',
  principalName: 'ci-bot',
  keyPrefix: 'pgs_1a2b',
};

type Card = 'request' | 'model' | 'caller' | 'cost' | 'references';
type Field = Exclude<keyof UsageRecord, '$typeName' | '$unknown'>;

/** A field that the contract gets later makes the type check of this map fail. */
const EXPECTED: Readonly<Record<Field, readonly [Card, string, string]>> = {
  occurredAt: ['request', 'Time', '2026-12-31T10:00:05.123Z'],
  kind: ['request', 'Call', 'User call'],
  outcome: ['request', 'Result', 'Upstream error'],
  httpStatus: ['request', 'HTTP status', '502'],
  errorCode: ['request', 'Error code', 'an-error-code'],
  endpoint: ['request', 'Endpoint', 'chat_completions'],
  stream: ['request', 'Stream', 'Yes'],
  durationMs: ['request', 'Duration', '12.4 s (12,400 ms)'],
  firstByteMs: ['request', 'Time to first byte', '850 ms'],
  modelName: ['model', 'Model', 'gpt-x'],
  provider: ['model', 'Provider', 'openai'],
  vendorModel: ['model', 'Model at the provider', 'gpt-5.5-2026'],
  modelId: ['model', 'Model ID', '0190a1d1-0000-7000-8000-0000000000d1'],
  modelCredentialId: ['model', 'Credential ID', '0190a1d2-0000-7000-8000-0000000000d2'],
  credentialGeneration: ['model', 'Credential generation', '7'],
  principalName: ['caller', 'Caller', 'ci-bot'],
  principalPrn: ['caller', 'Principal', PERSON],
  keyPrefix: ['caller', 'Key prefix', 'pgs_1a2b'],
  apiKeyId: ['caller', 'API key ID', '0190a1e5-0000-7000-8000-0000000000b1'],
  teamName: ['caller', 'Team', 'Platform Team'],
  teamId: ['caller', 'Team ID', TEAM],
  projectName: ['caller', 'Project', 'Inference'],
  projectId: ['caller', 'Project ID', '0190a1c3-0000-7000-8000-0000000000f2'],
  orgId: ['caller', 'Organization ID', ORG],
  inputTokens: ['cost', 'Input tokens (not cached)', '1,000'],
  outputTokens: ['cost', 'Output tokens', '200'],
  cacheReadTokens: ['cost', 'Cache read tokens', '300'],
  cacheWriteTokens: ['cost', 'Cache write tokens', '400'],
  priceInput: ['cost', 'Input price, for 1 million tokens', '$2.50'],
  priceOutput: ['cost', 'Output price, for 1 million tokens', '$10.00'],
  priceCacheRead: ['cost', 'Cache read price, for 1 million tokens', '$0.25'],
  priceCacheWrite: ['cost', 'Cache write price, for 1 million tokens', '$3.75'],
  costUsd: ['cost', 'Cost', '$0.012345'],
  costStatus: ['cost', 'Price status', 'Priced'],
  usageSource: ['cost', 'Token numbers', 'Estimated by the gateway'],
  usageAsked: ['cost', 'Usage numbers asked', 'Yes'],
  id: ['references', 'Record ID', ID],
  requestId: ['references', 'Request ID', '0190a1e8-0000-7000-8000-0000000000e8'],
  correlationId: ['references', 'Correlation ID', '0190a1e9-0000-7000-8000-0000000000e9'],
  parentId: ['references', 'Parent call', PARENT],
};

const answer = (partial: Partial<UsageRecord> = {}, visibility = UsageVisibility.SCOPE): GetUsageRecordResponse =>
  ({ visibility, includedKinds: [], record: usageRecord(partial) }) as unknown as GetUsageRecordResponse;
const view = (partial: Partial<UsageRecord> = {}, visibility = UsageVisibility.SCOPE, emails = NO_EMAILS): RecordView => recordView(answer(partial, visibility), SCOPE, emails) as RecordView;
const fact = (of: RecordView, card: Card, label: string) => of[card].find((entry) => entry.label === label);

describe('recordView', () => {
  it.each(Object.entries(EXPECTED))('shows the field %s', (_field, [card, label, value]) => {
    expect(fact(view(FULL), card, label)?.value).toBe(value);
  });

  it('shows "–" for each field that a record does not hold', () => {
    const empty = view({ httpStatus: undefined, errorCode: '', firstByteMs: undefined, priceInput: undefined, inputTokens: undefined, teamId: '', teamName: '', parentId: '', modelId: '' });
    for (const [card, label] of [
      ['request', 'HTTP status'],
      ['request', 'Error code'],
      ['request', 'Time to first byte'],
      ['cost', 'Input price, for 1 million tokens'],
      ['cost', 'Input tokens (not cached)'],
      ['caller', 'Team'],
      ['caller', 'Team ID'],
      ['model', 'Model ID'],
      ['references', 'Parent call'],
    ] as const)
      expect(fact(empty, card, label)?.value, label).toBe('–');
    expect(fact(empty, 'references', 'Parent call')?.href).toBeUndefined();
  });

  it('gives one line for each part of the cost, and no line for a part with no tokens', () => {
    expect(view(FULL).parts).toEqual([
      '1,000 input tokens × $2.50 per 1 million',
      '300 cache read tokens × $0.25 per 1 million',
      '400 cache write tokens × $3.75 per 1 million',
      '200 output tokens × $10.00 per 1 million',
    ]);
    expect(view({ inputTokens: 5n, outputTokens: 0n, cacheReadTokens: undefined, priceInput: undefined }).parts).toEqual(['5 input tokens: no price']);
  });

  it('shows the exact cost of the gateway, and never $0 for no price or no tokens', () => {
    expect(fact(view({ costUsd: '0.000012345' }), 'cost', 'Cost')?.value).toBe('$0.000012345');
    const noPrice = view({ costStatus: CostStatus.NO_PRICE, costUsd: undefined });
    expect(fact(noPrice, 'cost', 'Cost')?.value).toBe('No price');
    expect(fact(noPrice, 'cost', 'Price status')?.value).toBe('No price');
    const noTokens = view({ costStatus: CostStatus.NO_TOKENS, costUsd: undefined, inputTokens: undefined, outputTokens: undefined });
    expect(fact(noTokens, 'cost', 'Cost')?.value).toBe('–');
    expect(noTokens.parts).toEqual([]);
  });

  it('marks the tokens and the cost of an estimate', () => {
    const estimated = view(FULL);
    expect(fact(estimated, 'cost', 'Cost')?.estimated).toBe(true);
    expect(fact(estimated, 'cost', 'Output tokens')?.estimated).toBe(true);
    expect(fact(view(), 'cost', 'Cost')?.estimated).toBeFalsy();
    expect(fact(view({ usageSource: UsageSource.ESTIMATED, costStatus: CostStatus.NO_PRICE }), 'cost', 'Cost')?.estimated).toBeFalsy();
  });

  it('has each note for its case only', () => {
    const noPrice = 'No price. The model had no price when the call ran.';
    const estimate = 'The gateway estimated the tokens. The server sent no usage numbers.';
    const asked = 'The gateway asked for usage numbers. If the server refuses the option, turn it off in Models.';
    expect(view().notes).toEqual([]);
    expect(view({ costStatus: CostStatus.NO_PRICE }).notes).toEqual([noPrice]);
    expect(view({ usageSource: UsageSource.ESTIMATED }).notes).toEqual([estimate]);
    expect(view({ usageAsked: true, outcome: UsageOutcome.UPSTREAM_ERROR }).notes).toEqual([asked]);
    expect(view({ usageAsked: true }).notes).toEqual([]);
    expect(view({ usageAsked: false, outcome: UsageOutcome.UPSTREAM_ERROR }).notes).toEqual([]);
  });

  // SMA-1172. A judge call has no price by design. It is not a fault of the Models configuration.
  const systemNote = 'The operator pays for this call. It has no price here.';

  it('a judge record has the note of a system call', () => {
    const judge = view({ kind: UsageKind.JUDGE, costStatus: CostStatus.NO_PRICE, costUsd: undefined });
    expect(judge.notes).toEqual([systemNote]);
    expect(fact(judge, 'cost', 'Cost')?.value).toBe('No price');
  });

  it('a user call with no price keeps its note', () => {
    expect(view({ kind: UsageKind.MODEL, costStatus: CostStatus.NO_PRICE, costUsd: undefined }).notes).toEqual(['No price. The model had no price when the call ran.']);
  });

  it('a judge record with no tokens has no price note', () => {
    const judge = view({ kind: UsageKind.JUDGE, costStatus: CostStatus.NO_TOKENS, usageSource: UsageSource.NONE, costUsd: undefined, inputTokens: undefined, outputTokens: undefined });
    expect(judge.notes).toEqual([]);
  });

  // The note under the fact list gives the reason, so a line for each kind of token adds nothing.
  it('a judge record has no line for a part of the cost, and a user call with no price keeps its lines', () => {
    const unpriced = { costStatus: CostStatus.NO_PRICE, costUsd: undefined, inputTokens: 600n, outputTokens: 50n, cacheReadTokens: 400n, priceInput: undefined, priceOutput: undefined };
    expect(view({ ...unpriced, kind: UsageKind.JUDGE }).parts).toEqual([]);
    expect(view({ ...unpriced, kind: UsageKind.MODEL }).parts).toEqual(['600 input tokens: no price', '400 cache read tokens: no price', '50 output tokens: no price']);
  });

  it('says whose key, team and project a judge record names', () => {
    expect(view({ kind: UsageKind.JUDGE }).callerNote).toBe('The key, team and project are those of the call that the judge checked.');
    expect(view({ kind: UsageKind.MODEL }).callerNote).toBeNull();
  });

  it('links a judge call to its parent in the same scope', () => {
    const judge = recordView(answer({ kind: UsageKind.JUDGE, parentId: PARENT }), { kind: 'team', orgId: ORG, teamId: TEAM }, NO_EMAILS) as RecordView;
    expect(fact(judge, 'request', 'Call')?.value).toBe('Tool policy judge');
    expect(fact(judge, 'caller', 'Caller')?.value).toBe('Tool policy judge');
    expect(fact(judge, 'references', 'Parent call')?.href).toBe(`/gateway/orgs/${ORG}/teams/${TEAM}/logs/${PARENT}`);
  });

  // SMA-1174. A user call links to the list of its judge calls. The link holds the request ID and the
  // UTC day of the record and the next day, and no person, key or token.
  const REQUEST = '0190a1e8-0000-7000-8000-0000000000e8';
  const at = (iso: string) => ({ seconds: BigInt(Date.parse(iso) / 1000), nanos: 0 }) as never;
  const judgeLink = (of: RecordView) => fact(of, 'references', 'Judge calls');
  const linked = (partial: Partial<UsageRecord>, scope: Parameters<typeof recordView>[1] = SCOPE, visibility = UsageVisibility.SCOPE) =>
    judgeLink(recordView(answer({ kind: UsageKind.MODEL, requestId: REQUEST, occurredAt: at('2026-12-31T10:00:05Z'), ...partial }, visibility), scope, NO_EMAILS) as RecordView);

  it.each([
    [{ kind: 'organization', orgId: ORG }, `/gateway/orgs/${ORG}/logs`],
    [{ kind: 'team', orgId: ORG, teamId: TEAM }, `/gateway/orgs/${ORG}/teams/${TEAM}/logs`],
    [{ kind: 'project', orgId: ORG, projectId: TEAM }, `/gateway/orgs/${ORG}/projects/${TEAM}/logs`],
  ] as const)('a user call links to its judge calls in the same scope (%o)', (scope, path) => {
    const link = linked({}, scope);
    expect(link?.value).toBe('Show the judge calls of this request');
    expect(link?.href).toBe(`${path}?range=custom&from=2026-12-31&to=2027-01-01&calls=system&request=${REQUEST}`);
  });

  it.each([
    ['2026-11-21T08:00:00Z', 'from=2026-11-21&to=2026-11-22'],
    ['2026-12-31T23:59:59Z', 'from=2026-12-31&to=2027-01-01'],
    ['2028-02-28T23:59:00Z', 'from=2028-02-28&to=2028-02-29'],
  ])('the link holds the day of the record and the next day (%s)', (time, days) => {
    expect(linked({ occurredAt: at(time) })?.href).toContain(days);
  });

  it('gives no link in the own view, for a judge record, or for a record with no request ID', () => {
    expect(linked({}, SCOPE, UsageVisibility.OWN)).toBeUndefined();
    expect(linked({ kind: UsageKind.JUDGE })).toBeUndefined();
    expect(linked({ requestId: '' })).toBeUndefined();
    expect(linked({ requestId: 'not-an-id' })).toBeUndefined();
  });

  // The record of the parent is written when its request ends, and it can be lost. So the link of a
  // judge record can give "Request not found", and the page says why.
  it('says why the link to a parent call can show no request', () => {
    expect(view({ kind: UsageKind.JUDGE, parentId: PARENT }).referenceNote).toBe(
      'The gateway writes the record of the parent call when that call ends. Before that, and after the gateway removes it, the link shows no request.',
    );
    expect(view({ kind: UsageKind.JUDGE, parentId: '' }).referenceNote).toBeNull();
    expect(view({ kind: UsageKind.MODEL, parentId: '' }).referenceNote).toBeNull();
  });

  it('shows "You" in the own view, and the email address or the PRN in the scope view', () => {
    const person = { principalPrn: PERSON, principalName: '', apiKeyId: '', keyPrefix: '' };
    expect(fact(view(person, UsageVisibility.OWN), 'caller', 'Caller')?.value).toBe('You');
    expect(fact(view(person), 'caller', 'Caller')?.value).toBe(PERSON);
    expect(fact(view(person, UsageVisibility.SCOPE, new Map([[PERSON, 'ada@example.test']])), 'caller', 'Caller')?.value).toBe('ada@example.test');
  });

  it('gives null for an answer with no record', () => {
    expect(recordView({ visibility: UsageVisibility.SCOPE } as unknown as GetUsageRecordResponse, SCOPE, NO_EMAILS)).toBeNull();
  });
});
