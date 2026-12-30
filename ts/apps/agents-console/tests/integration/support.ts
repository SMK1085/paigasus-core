// SPDX-License-Identifier: Apache-2.0
//
// Helpers for the integration tests. A page of this app uses the runtime of lib/console.ts directly, so
// a test goes through the REAL currentSession(), discovery() and myScopes().
//
// installSession() writes a record into the session store of the process and puts its id into the cookie
// of the tests/support/next-headers.ts double. So a test needs no identity provider. The store comes
// from authRuntime() in lib/auth.ts, a process singleton, so the page under test reads the same store.
import { randomUUID } from 'node:crypto';
import { SESSION_COOKIE, type SessionRecord } from '@paigasus/auth/server';
import { startFakeAgents, startFakeGateway, startFakeIam, type FakeAgents, type FakeGateway, type FakeIam } from '@paigasus/console-core/testing';
import { authRuntime } from '../../lib/auth';
import { setRequestCookies } from '../support/next-headers';
import { stubConsoleEnv } from '../support/env';

export type IntegrationEnv = {
  readonly iam: FakeIam;
  /** The gRPC side of the agent host. */
  readonly agents: FakeAgents;
  /** The HTTP side of the agent host: a plain `GET /v1/service-info` server. */
  readonly agentsHttp: FakeGateway;
};

/**
 * Starts the fakes and stubs the environment. Call it in `beforeAll`: getRuntimeConfig() keeps its first
 * successful parse. The three PAIGASUS_DISCOVERY_*_MS values make each render probe again, so no case
 * reads a descriptor of an earlier case. There is no `gateway` entry without `gatewayUrl`.
 */
export async function startIntegrationEnv(options: { readonly gatewayUrl?: string } = {}): Promise<IntegrationEnv> {
  const [iam, agents, agentsHttp] = await Promise.all([startFakeIam(), startFakeAgents(), startFakeGateway()]);
  stubConsoleEnv({
    PAIGASUS_SERVICES: JSON.stringify({ iam: iam.httpUrl, agents: agentsHttp.url, ...(options.gatewayUrl === undefined ? {} : { gateway: options.gatewayUrl }) }),
    PAIGASUS_IAM_GRPC_URL: iam.grpcUrl,
    PAIGASUS_AGENTS_GRPC_URL: agents.grpcUrl,
    PAIGASUS_DISCOVERY_NEGATIVE_MS: '1',
    PAIGASUS_DISCOVERY_FRESH_MS: '2',
    PAIGASUS_DISCOVERY_STALE_MS: '3',
  });
  return { iam, agents, agentsHttp };
}

export async function stopIntegrationEnv(env: IntegrationEnv): Promise<void> {
  await Promise.all([env.iam.close(), env.agents.close(), env.agentsHttp.close()]);
}

const SESSION_TTL_MS = 999_000;

/** Installs a live session with a new id. Returns the bearer token that each call of the test carries. */
export async function installSession(token = 'tok-integration'): Promise<string> {
  const runtime = await authRuntime();
  const sid = randomUUID();
  const now = Date.now();
  const record: SessionRecord = {
    version: 2,
    rev: 0,
    accessToken: token,
    accessExpiresAt: now + SESSION_TTL_MS,
    absoluteExpiresAt: now + SESSION_TTL_MS,
    idToken: 'id-token-integration',
    idTokenClaims: { iss: 'https://idp.example.test', sub: 'integration-subject' },
    principal: { principalPrn: null, issuer: 'https://idp.example.test', subject: 'integration-subject', memberships: [], roleGrants: [], grantsAvailable: false },
  };
  if (!(await runtime.store.set(sid, record, SESSION_TTL_MS, null))) throw new Error('installSession: the store refused the insert');
  setRequestCookies({ [SESSION_COOKIE]: sid });
  return token;
}
