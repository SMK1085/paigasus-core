// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The time of an audit row uses the shared date component (SMA-1112). The test renders the page and
// reads the `time` elements.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';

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
const { Providers } = await import('../../app/providers');

describe('audit page dates', () => {
  it('shows the time of each entry in the shared format', async () => {
    const page = await AuditPage({ searchParams: Promise.resolve({}) });
    document.body.innerHTML = renderToStaticMarkup(
      <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
        {page}
      </Providers>,
    );
    const times = [...document.body.querySelectorAll('time')];
    expect(times.map((time) => [time.getAttribute('datetime'), time.textContent])).toEqual([['2026-09-19T00:00:00Z', '19 Sep 2026, 00:00 UTC']]);
  });
});
