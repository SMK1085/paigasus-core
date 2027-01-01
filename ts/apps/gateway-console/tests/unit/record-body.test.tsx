// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The cards of one record (SMA-1163): a name of a tenant stays readable, and axe finds nothing.
import type { ReactElement, ReactNode } from 'react';
import { cleanup, render, screen } from '@testing-library/react';
import { ZoneProvider } from '@paigasus/app-shell';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { UsageVisibility, UsageSource } from '@paigasus/sdk/usage/types';
import type { GetUsageRecordResponse } from '@paigasus/sdk/usage';
import { RecordBody } from '../../app/(console)/logs/record-body';
import { recordView } from '../../app/(console)/logs/record-view';
import { expectNoAxeViolations } from '../support/axe';
import { usageRecord } from '../support/usage-answers';

vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a> }));

const inZone = (element: ReactElement) =>
  render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );

afterEach(cleanup);

const answer = { visibility: UsageVisibility.SCOPE, record: usageRecord({ modelName: 'gpt\u202Elaiv', usageSource: UsageSource.ESTIMATED }) } as unknown as GetUsageRecordResponse;

describe('RecordBody', () => {
  it('shows a hidden character of a model name as a code, marks an estimate, and has no axe finding', async () => {
    const view = recordView(answer, { kind: 'organization', orgId: 'o' }, new Map());
    if (view === null) throw new Error('no record');
    inZone(<RecordBody record={view} />);
    expect(screen.getByText('gpt[U+202E]laiv').tagName).toBe('BDI');
    expect(screen.getAllByText('est.').length).toBeGreaterThan(0);
    expect(screen.getByRole('list', { name: 'Parts of the cost' }).children).toHaveLength(2);
    await expectNoAxeViolations();
  });
});
