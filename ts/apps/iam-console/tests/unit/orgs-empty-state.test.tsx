// SPDX-License-Identifier: Apache-2.0
//
// The "no organizations" empty state of /iam/orgs (SMA-974 spec § 9.4). A person who logged in before opening
// the invite link reads what to do. The page's accessors are mocked at the lib/console boundary.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ToastProvider } from '@paigasus/ui';

vi.mock('../../lib/console', () => ({
  myScopes: () => Promise.resolve({ ok: true, value: { entries: [], grantsListed: true, hiddenCount: 0 } }),
  iamClients: () => Promise.resolve({ tenancy: {} }),
  mayI: () => Promise.resolve(() => Promise.resolve(false)),
  iamClientsForAction: vi.fn(),
  currentPrincipal: vi.fn(),
}));

const { default: OrganizationsPage } = await import('../../app/(console)/orgs/page');
const { Providers } = await import('../../app/providers');

describe('the organizations page', () => {
  it('the_empty_state_says_to_open_the_invite_link_again', async () => {
    const html = renderToStaticMarkup(
      <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
        <ToastProvider>{await OrganizationsPage({ searchParams: Promise.resolve({}) })}</ToastProvider>
      </Providers>,
    );

    expect(html).toContain('You have no organizations yet');
    expect(html).toContain('Ask an administrator to add you to an organization. If you got an invite link, open it again.');
  });
});
