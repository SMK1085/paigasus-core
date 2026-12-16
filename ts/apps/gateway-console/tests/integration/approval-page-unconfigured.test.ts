// SPDX-License-Identifier: Apache-2.0
//
// The approval page with no PAIGASUS_AGENTS_GRPC_URL (SMA-795). Its own file, because
// getRuntimeConfig() memoizes per module registry. The page shows the not-available text and never
// reads the session: no cookie is set and no redirect is thrown.
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

// connection() throws outside a Next request scope. The page only awaits it to opt out of prerender.
vi.mock('next/server', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/server')>()), connection: () => Promise.resolve() }));

const { default: ApprovalPage } = await import('../../app/(approval)/approvals/[token]/page');
const { COPY } = await import('../../app/(approval)/approvals/[token]/state');

const T = `v1.${'A'.repeat(43)}.${'B'.repeat(43)}`;

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

describe('ApprovalPage without an agent host', () => {
  it('shows the not-available text and reads no session', async () => {
    // No cookie is set. A session read would redirect to sign-in, and the page would throw.
    const html = renderToStaticMarkup(await ApprovalPage({ params: Promise.resolve({ token: T }) }));

    expect(html).toContain(COPY.notConfigured);
    expect(html).not.toContain('approval-args');
  });
});
