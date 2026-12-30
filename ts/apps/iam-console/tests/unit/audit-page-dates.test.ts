// SPDX-License-Identifier: Apache-2.0
//
// The time of an audit row uses the shared date component (SMA-1112). The test reads the element tree
// that the page returns, as dead-letters-page.test.ts does.
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { DateTime } from '@paigasus/ui';

vi.mock('../../lib/console', () => ({
  sessionToken: () => Promise.resolve('tok'),
  discovery: () => ({ getServiceState: () => Promise.resolve({ state: 'available', service: 'iam', capabilities: ['iam.audit.query'] }) }),
  iamClients: () => Promise.resolve({ audit: {} }),
}));
vi.mock('../../app/(console)/audit/load', () => ({
  auditGate: () => 'ok',
  loadAuditPage: () =>
    Promise.resolve({
      ok: true,
      value: {
        cursor: '',
        nextCursor: null,
        rows: [{ id: 'a1', occurredAt: '2026-09-19T00:00:00.000Z', actorPrn: 'p', action: 'CreateTeam', resourcePrn: 'r', outcome: 'allow', correlationId: 'c' }],
      },
    }),
}));

const { default: AuditPage } = await import('../../app/(console)/audit/page');

function* walk(node: ReactNode): Generator<ReactElement> {
  if (Array.isArray(node)) {
    for (const child of node) yield* walk(child as ReactNode);
    return;
  }
  if (!isValidElement(node)) return;
  yield node;
  for (const value of Object.values(node.props as Record<string, unknown>)) yield* walk(value as ReactNode);
}

describe('audit page dates', () => {
  it('gives the time of each entry to DateTime', async () => {
    const tree = await AuditPage({ searchParams: Promise.resolve({}) });
    const dates = [...walk(tree)].filter((element) => element.type === DateTime);
    expect(dates.map((element) => (element.props as { value: unknown }).value)).toEqual(['2026-09-19T00:00:00.000Z']);
  });
});
