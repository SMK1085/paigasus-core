// SPDX-License-Identifier: Apache-2.0
//
// The access card of an external agent (SMA-1073): the page and the three Server Actions, with the REAL
// session, discovery and clients, a fake IAM with the rules of the grants, and a fake agent host.
import { createElement, type ReactNode } from 'react';
import { Code } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, principalPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { createFakeExternalAgents, denial, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { LinkProvider, ToastProvider } from '@paigasus/ui';
import { ACCESS_COPY } from '../../app/_components/agent-access-copy';
import { agentPrn } from '../../lib/agent-prn';
import { agentUser, createFakeAgentAccess, type FakeAgentAccess, type FakeAgentAccessOptions, type FakeGrant } from '../support/fake-agent-access';
import { setRequestCookies } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  usePathname: () => '/orgs',
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children) }));

const { grantAgentAccessAction, revokeAgentAccessAction, searchPeopleAction } = await import('../../app/(console)/orgs/[org]/agents/external/access/actions');
const { default: DetailPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/page');

const ORG = '0190a100-0000-7000-8000-00000000000a';
const OTHER_ORG = '0190a100-0000-7000-8000-00000000000b';
const AGENT = '0190a100-0000-7000-8000-0000000000b1';
const DISABLED = '0190a100-0000-7000-8000-0000000000b2';
const ARCHIVED = '0190a100-0000-7000-8000-0000000000b3';
const UNKNOWN = '0190a100-0000-7000-8000-0000000000bf';
const ORG_PRN = organizationPrn(ORG);
const PRN = agentPrn(ORG, AGENT);
const ann = principalPrn('0190a1e5-0000-7000-8000-0000000000aa');
const bob = principalPrn('0190a1e5-0000-7000-8000-0000000000ab');
const outsider = principalPrn('0190a1e5-0000-7000-8000-0000000000af');
const bot = principalPrn('0190a1e5-0000-7000-8000-0000000000c1');
const HIDDEN_TEXT = 'IAM-MESSAGE-4711';

let env: IntegrationEnv;
let access: FakeAgentAccess;

function world(options: Partial<FakeAgentAccessOptions> = {}, over: FakeIamHandlers = {}): void {
  access = createFakeAgentAccess({
    orgPrn: ORG_PRN,
    people: [
      { prn: ann, email: 'ann@example.test', displayName: 'Ann Lee' },
      { prn: bob, email: 'bob@example.test', displayName: 'Bob' },
    ],
    accounts: [{ prn: bot, ownerPrn: ORG_PRN, name: 'build-bot', status: 'active' }],
    ...options,
  });
  env.iam.setHandlers({ ...access.handlers, ...over });
}
const iamCalls = (method: 'authz.grantRole' | 'authz.revokeRole' | 'authz.listRoleGrants' | 'users.searchUsers' | 'serviceAccounts.listServiceAccounts') =>
  env.iam.callsTo(method).map((call) => call.request as Record<string, unknown>);

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  env.iam.calls.length = 0;
  env.iam.setServiceInfo({ service: 'iam', version: '1', capabilities: ['iam.authz.cedar'] });
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.external'] });
  env.agents.externalCalls.length = 0;
  env.agents.setHandlers(
    createFakeExternalAgents({
      orgId: ORG,
      seeds: [
        { id: AGENT, label: 'planner', url: 'https://a.example.com/' },
        { id: DISABLED, label: 'paused', url: 'https://b.example.com/', enabled: false },
        { id: ARCHIVED, label: 'gone', url: 'https://c.example.com/', archived: true },
      ],
    }),
  );
  world();
});
afterEach(() => {
  resetDiscoveryForTest();
});

/** The access card only. */
async function card(agent = AGENT): Promise<string> {
  const html = renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents', iam: '/iam' }}>
      <LinkProvider link={({ href, children }) => <a href={href}>{children}</a>}>
        <ToastProvider>{await DetailPage({ params: Promise.resolve({ org: ORG, agent }) })}</ToastProvider>
      </LinkProvider>
    </ZoneProvider>,
  );
  return html.slice(html.indexOf('data-testid="external-agent-access"'), html.indexOf('data-testid="external-agent-observed"'));
}
/** The rows as [name, type, scope, can remove]. */
const rows = (html: string): unknown[] =>
  [...html.matchAll(/<tr[^>]*data-testid="access-row".*?<\/tr>/gs)].map(([row]) => [
    /<bdi>(.*?)<\/bdi>/.exec(row)?.[1],
    /Person|Service account/.exec(row)?.[0],
    /This agent and organization|Organization \(this agent: not known\)|This agent|Organization/.exec(row)?.[0],
    row.includes('data-testid="access-remove"'),
  ]);

describe('the access card', () => {
  it('shows each principal one time, with the name, the type and the scope of the role', async () => {
    world({
      grants: [agentUser(1, ann, PRN), agentUser(2, bot, PRN), agentUser(3, ann, ORG_PRN), agentUser(4, bob, ORG_PRN), agentUser(5, outsider, PRN), agentUser(6, bob, agentPrn(ORG, DISABLED))],
    });
    const html = await card();
    expect(rows(html)).toEqual([
      ['ann@example.test', 'Person', 'This agent and organization', true],
      ['bob@example.test', 'Person', 'Organization', false],
      ['build-bot', 'Service account', 'This agent', true],
      // IAM does not show this person in the scope of the organization, so the name is the PRN.
      [outsider, 'Person', 'This agent', true],
    ]);
    expect(html).toContain(ann);
    expect(html).toContain('data-testid="access-give"');
    expect(html).toContain(`href="/iam/orgs/${ORG}/members"`);
    expect(html).toContain(ACCESS_COPY.others);
  });

  it('says that nobody has access, and reads no service account for that', async () => {
    expect(await card()).toContain(ACCESS_COPY.empty);
    expect(iamCalls('serviceAccounts.listServiceAccounts')).toEqual([]);
  });

  it('has no control for a caller who cannot change roles', async () => {
    world({ mayWrite: false, grants: [agentUser(1, ann, PRN)] });
    const html = await card();
    expect(rows(html)).toEqual([['ann@example.test', 'Person', 'This agent', false]]);
    expect(html).not.toContain('data-testid="access-give"');
  });

  it('says that the caller cannot see the list, and shows no row and no control', async () => {
    world({ mayList: false, grants: [agentUser(1, ann, PRN)] });
    const html = await card();
    expect(html).toContain(ACCESS_COPY.denied);
    expect(html).not.toContain('ann@');
    expect(html).not.toContain('data-testid="access-give"');
  });

  it('shows the grants at the agent when the list of the organization fails', async () => {
    world({ grants: [agentUser(1, ann, PRN)] });
    const list = access.handlers['authz.listRoleGrants'];
    env.iam.setHandlers({
      ...access.handlers,
      'authz.listRoleGrants': (req, ctx) => {
        if (req.scopePrn === ORG_PRN) throw denial();
        return list!(req, ctx);
      },
    });
    const html = await card();
    expect(rows(html)).toEqual([['ann@example.test', 'Person', 'This agent', true]]);
    expect(html).toContain(ACCESS_COPY.organizationUnknown);
  });

  it('does not say that nobody has access when the roles at the organization are not known', async () => {
    env.iam.setHandlers({
      ...access.handlers,
      'authz.listRoleGrants': (req) => {
        if (req.scopePrn === ORG_PRN) throw denial();
        return { grants: [] };
      },
    });
    const html = await card();
    expect(html).toContain(ACCESS_COPY.emptyAtAgent);
    expect(html).not.toContain(ACCESS_COPY.empty);
  });

  it('does not say "Organization" only for a person whose grant at the agent can be after the cut', async () => {
    const many: FakeGrant[] = Array.from({ length: 1000 }, (_, index) => agentUser(index, principalPrn(`0190a1e5-0000-7000-9000-${String(index).padStart(12, '0')}`), PRN));
    world({ grants: [...many, agentUser(5000, ann, PRN), agentUser(5001, ann, ORG_PRN)] });
    expect(rows(await card())).toContainEqual(['ann@example.test', 'Person', 'Organization (this agent: not known)', false]);
  });

  it('shows an error in the card only, with no text of IAM', async () => {
    world(
      {},
      {
        'authz.listRoleGrants': () => {
          throw denial({ code: Code.Unavailable, reason: 'store-unavailable' });
        },
      },
    );
    const html = await card();
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('the principal is not allowed');
  });

  it('makes no call on an IAM with no role administration', async () => {
    env.iam.setServiceInfo({ service: 'iam', version: '1', capabilities: [] });
    expect(await card()).toContain(ACCESS_COPY.disabled);
    expect(iamCalls('authz.listRoleGrants')).toEqual([]);
  });

  it('says that a disabled agent takes no call, and still offers the grant', async () => {
    const html = await card(DISABLED);
    expect(html).toContain(ACCESS_COPY.disabledAgent);
    expect(html).toContain('data-testid="access-give"');
  });

  it('offers only a removal at an archived agent', async () => {
    world({ grants: [agentUser(1, ann, agentPrn(ORG, ARCHIVED))] });
    const html = await card(ARCHIVED);
    expect(html).toContain(ACCESS_COPY.archivedAgent);
    expect(html).not.toContain('data-testid="access-give"');
    expect(rows(html)).toEqual([['ann@example.test', 'Person', 'This agent', true]]);
  });

  it('is read-only in an archived organization', async () => {
    const grants = [agentUser(1, ann, PRN)];
    world(
      { grants },
      {
        'authn.whoAmI': () => ({ principalPrn: bob, status: 'active', issuer: 'i', subject: 's', memberships: [{ id: 'm', principalPrn: bob, nodePrn: ORG_PRN }] }),
        'tenancy.getOrganization': () => ({ organization: { prn: ORG_PRN, slug: 'o', name: 'O', status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED } }),
      },
    );
    const html = await card();
    expect(html).toContain(ACCESS_COPY.readOnly);
    expect(rows(html)).toEqual([['ann@example.test', 'Person', 'This agent', false]]);
    expect(html).not.toContain('data-testid="access-give"');
  });

  it('shows 1,000 people of a longer list, and says that the list is cut', async () => {
    const many: FakeGrant[] = Array.from({ length: 1001 }, (_, index) => agentUser(index, principalPrn(`0190a1e5-0000-7000-9000-${String(index).padStart(12, '0')}`), PRN));
    world({ grants: many });
    const html = await card();
    expect(html).toContain(ACCESS_COPY.truncated);
    // One page of the table. A cut list has no filter.
    expect(rows(html)).toHaveLength(50);
    expect(html).not.toContain(ACCESS_COPY.filter);
    const offsets = iamCalls('authz.listRoleGrants').filter((call) => call['scopePrn'] === PRN && call['principalKind'] === 1);
    expect(offsets.map((call) => [call['limit'], call['offset']])).toEqual([
      [200, 0n],
      [200, 200n],
      [200, 400n],
      [200, 600n],
      [200, 800n],
      [1, 1000n],
    ]);
  });
});

describe('grantAgentAccessAction', () => {
  it('grants the role at the agent, in the canonical form of the PRNs', async () => {
    const upper = ann.replace('0000000000aa', '0000000000AA');
    expect(await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ` ${upper} ` })).toEqual({ kind: 'done', effect: 'granted' });
    expect(iamCalls('authz.grantRole')).toMatchObject([{ principalPrn: ann, roleKey: 'agent_user', scopePrn: PRN }]);
  });

  it('says that the principal has the role already, and writes nothing', async () => {
    world({ grants: [agentUser(1, ann, PRN)] });
    expect(await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ann })).toEqual({ kind: 'done', effect: 'already' });
    expect(iamCalls('authz.grantRole')).toEqual([]);
  });

  it('does not take a role at the organization for a role at the agent', async () => {
    world({ grants: [agentUser(1, ann, ORG_PRN)] });
    expect(await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ann })).toEqual({ kind: 'done', effect: 'granted' });
  });

  it('ignores a role of the browser', async () => {
    await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ann, roleKey: 'org_admin' } as never);
    expect(access.grants().map((grant) => grant.roleKey)).toEqual(['agent_user']);
  });

  it.each([
    ['an archived agent', agentPrn(ORG, ARCHIVED), 'archived'],
    ['an agent that the host does not know', agentPrn(ORG, UNKNOWN), 'forbidden'],
    ['an agent of another organization', agentPrn(OTHER_ORG, AGENT), 'forbidden'],
  ])('writes nothing for %s', async (_name, target, failure) => {
    expect(await grantAgentAccessAction({ agentPrn: target, principalPrn: ann })).toMatchObject({ kind: 'failure', failure });
    expect(iamCalls('authz.grantRole')).toEqual([]);
  });

  it('writes nothing when the agent host does not answer', async () => {
    env.agents.setHandlers({
      getExternalAgent: () => {
        throw denial({ code: Code.Unavailable, reason: 'store-unavailable' });
      },
    });
    expect(await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ann })).toMatchObject({ kind: 'failure', failure: 'not-checked' });
    expect(iamCalls('authz.grantRole')).toEqual([]);
  });

  it.each<[string, Partial<FakeAgentAccessOptions>, string, string]>([
    ['the setting is off in IAM', { enabled: false }, ann, 'grants-disabled'],
    ['the caller has no right', { mayWrite: false }, ann, 'forbidden'],
    ['IAM does not know the principal', {}, outsider, 'principal-not-found'],
    ['the answer is lost', { loseAnswer: 'grant' }, ann, 'unknown'],
  ])('gives no success and no text of IAM when %s', async (_name, options, principal, failure) => {
    world(options);
    const result = await grantAgentAccessAction({ agentPrn: PRN, principalPrn: principal });
    expect(result).toMatchObject({ kind: 'failure', failure });
    expect(JSON.stringify(result)).not.toContain(HIDDEN_TEXT);
    expect(Object.keys(result).sort()).toEqual(['correlationId', 'failure', 'kind', 'presentation']);
  });

  it.each([null, {}, { agentPrn: PRN }, { agentPrn: ORG_PRN, principalPrn: ann }, { agentPrn: PRN, principalPrn: 'ann@example.test' }])('refuses %j with no call', async (input) => {
    expect(await grantAgentAccessAction(input as never)).toEqual({ kind: 'invalid' });
    expect(env.agents.externalCalls).toEqual([]);
    expect(iamCalls('authz.grantRole')).toEqual([]);
  });
});

describe('revokeAgentAccessAction', () => {
  const own = agentUser(1, ann, PRN);
  const input = { agentPrn: PRN, principalPrn: ann, grantId: own.id };

  it('removes the grant, and says that no role stays at the organization', async () => {
    world({ grants: [own] });
    expect(await revokeAgentAccessAction(input)).toEqual({ kind: 'done', effect: 'removed', atOrganization: false });
    expect(access.grants()).toEqual([]);
  });

  it('says that the principal still has the role at the organization', async () => {
    const atOrg = agentUser(2, ann, ORG_PRN);
    world({ grants: [own, atOrg] });
    expect(await revokeAgentAccessAction(input)).toEqual({ kind: 'done', effect: 'removed', atOrganization: true });
    expect(access.grants()).toEqual([atOrg]);
  });

  it('works while the setting is off in IAM', async () => {
    world({ enabled: false, grants: [own] });
    expect(await revokeAgentAccessAction(input)).toMatchObject({ kind: 'done', effect: 'removed' });
  });

  it('gives a success with no call when the grant is gone', async () => {
    expect(await revokeAgentAccessAction(input)).toEqual({ kind: 'done', effect: 'removed', atOrganization: false });
    expect(iamCalls('authz.revokeRole')).toEqual([]);
  });

  it('gives a success when another admin removes the grant between the read and the write', async () => {
    world({ grants: [own] });
    env.iam.setHandlers({
      ...access.handlers,
      'authz.revokeRole': (req, ctx) => {
        access.drop(ann, PRN);
        return access.handlers['authz.revokeRole']!(req, ctx);
      },
    });
    expect(await revokeAgentAccessAction(input)).toMatchObject({ kind: 'done', effect: 'removed' });
  });

  it.each([
    ['of another principal', agentUser(7, bob, PRN)],
    ['at the organization', agentUser(7, ann, ORG_PRN)],
    ['of another role', { ...agentUser(7, ann, PRN), roleKey: 'org_admin' }],
  ])('does not revoke a grant %s', async (_name, foreign) => {
    world({ grants: [own, foreign] });
    expect(await revokeAgentAccessAction({ ...input, grantId: foreign.id })).toMatchObject({ kind: 'failure', failure: 'changed' });
    expect(access.grants()).toEqual([own, foreign]);
  });

  it('gives `unknown` for a lost answer, and `forbidden` with no right', async () => {
    world({ loseAnswer: 'revoke', grants: [own] });
    expect(await revokeAgentAccessAction(input)).toMatchObject({ kind: 'failure', failure: 'unknown' });
    world({ mayWrite: false, grants: [own] });
    expect(await revokeAgentAccessAction(input)).toMatchObject({ kind: 'failure', failure: 'forbidden' });
  });

  it('gives `null` for the organization when that read fails after the removal', async () => {
    world({ grants: [own] });
    env.iam.setHandlers({
      ...access.handlers,
      'authz.listRoleGrants': (req, ctx) => {
        if (req.scopePrn === ORG_PRN) throw denial({ code: Code.Unavailable, reason: 'store-unavailable' });
        return access.handlers['authz.listRoleGrants']!(req, ctx);
      },
    });
    expect(await revokeAgentAccessAction(input)).toEqual({ kind: 'done', effect: 'removed', atOrganization: null });
  });

  it('refuses an id that is not a UUID with no call', async () => {
    expect(await revokeAgentAccessAction({ ...input, grantId: 'x' })).toEqual({ kind: 'invalid' });
    expect(iamCalls('authz.listRoleGrants')).toEqual([]);
  });
});

describe('searchPeopleAction', () => {
  it('searches only the organization, and gives the name, the email and the PRN', async () => {
    expect(await searchPeopleAction({ orgId: ORG, text: ' ann ' })).toEqual({ kind: 'ok', people: [{ prn: ann, name: 'Ann Lee', email: 'ann@example.test' }] });
    expect(iamCalls('users.searchUsers')).toMatchObject([{ query: 'ann', scopePrn: ORG_PRN, limit: 20 }]);
  });

  it('gives fixed kinds for a refusal and for bad input', async () => {
    expect(await searchPeopleAction({ orgId: OTHER_ORG, text: 'ann' })).toEqual({ kind: 'forbidden' });
    env.iam.calls.length = 0;
    expect(await searchPeopleAction({ orgId: 'x', text: 'ann' })).toEqual({ kind: 'unavailable' });
    expect(await searchPeopleAction({ orgId: ORG, text: 'a' })).toEqual({ kind: 'unavailable' });
    expect(iamCalls('users.searchUsers')).toEqual([]);
  });
});

it('each action gives `relogin` with no session, and makes no call', async () => {
  setRequestCookies({});
  expect(await grantAgentAccessAction({ agentPrn: PRN, principalPrn: ann })).toEqual({ kind: 'relogin' });
  expect(await revokeAgentAccessAction({ agentPrn: PRN, principalPrn: ann, grantId: agentUser(1, ann, PRN).id })).toEqual({ kind: 'relogin' });
  expect(await searchPeopleAction({ orgId: ORG, text: 'ann' })).toEqual({ kind: 'relogin' });
  expect(env.iam.calls).toEqual([]);
});
