// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The list of a logs page for each choice of calls (SMA-1172). In the list of the system calls, the
// line above the table says what each row is, so no row has the mark "system".
import type { ReactNode } from 'react';
import { cleanup, render, screen } from '@testing-library/react';
import { ZoneProvider } from '@paigasus/app-shell';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { LogsFrame } from '../../app/(console)/logs/frame';
import { parseLogsQuery } from '../../app/(console)/logs/query';
import type { LogRowView } from '../../app/(console)/logs/view';

vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a> }));

afterEach(cleanup);

const NOW = new Date('2026-12-31T12:00:00Z');
const ROW: LogRowView = {
  id: 'r1',
  href: '/gateway/orgs/o/logs/r1',
  at: '2026-12-31T10:00:05.000Z',
  result: 'succeeded',
  httpStatus: null,
  model: 'judge-model',
  system: true,
  caller: { name: 'Tool policy judge', keyPrefix: null },
  place: null,
  inputTokens: 1_000,
  outputTokens: 50,
  estimated: false,
  cost: { text: 'No price', estimated: false },
  durationMs: 850,
};

async function show(calls: 'system' | 'all'): Promise<void> {
  const parsed = parseLogsQuery({ calls }, NOW);
  if (!parsed.ok) throw new Error('the query is refused');
  const load = {
    kind: 'ok',
    query: parsed.query,
    facets: { models: [], keys: [], teams: [], projects: [], failed: false, view: 'scope' },
    range: parsed.range,
    scope: { kind: 'organization', orgId: 'o' },
    visibility: 'scope',
    rows: [ROW],
    nextToken: null,
    loss: null,
  } as const;
  const frame = await LogsFrame({ load, path: '/gateway/orgs/o/logs', node: false, now: NOW });
  render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {frame}
    </ZoneProvider>,
  );
}

describe('LogsFrame', () => {
  it('shows no mark "system" in the list of the system calls', async () => {
    await show('system');
    expect(screen.getByTestId('log-row').textContent).toContain('judge-model');
    expect(screen.queryByText('system')).toBeNull();
  });

  it('marks a system call in the list of all calls', async () => {
    await show('all');
    expect(screen.getByText('system')).toBeTruthy();
  });
});
