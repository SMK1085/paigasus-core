// SPDX-License-Identifier: Apache-2.0
//
// The expiry value of the approval details (SMA-795, M7): an unreadable time shows a fixed text.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ApprovalDetails } from '../../app/(approval)/approvals/[token]/approval-details';
import { COPY, type ApprovalView } from '../../app/(approval)/approvals/[token]/state';

const VIEW: ApprovalView = {
  agentName: 'mailer',
  tool: 'send_email',
  prompt: 'Send?',
  displayArgs: '{}',
  displayArgsTruncated: false,
  argsHash: 'h',
  expiresAt: '2026-12-18T10:00:00Z',
  state: 'open',
  decision: null,
  decidedAt: null,
};

describe('ApprovalDetails expiry', () => {
  it('shows the time when it is readable', () => {
    expect(renderToStaticMarkup(<ApprovalDetails approval={VIEW} />)).toContain('data-testid="approval-expires">2026-12-18T10:00:00Z<');
  });

  it('shows the fixed unknown text when the time cannot be read', () => {
    expect(COPY.expiresUnknown).toBe('Unknown');
    expect(renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, expiresAt: '' }} />)).toContain('data-testid="approval-expires">Unknown<');
  });
});
