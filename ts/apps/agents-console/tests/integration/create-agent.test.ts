// SPDX-License-Identifier: Apache-2.0
//
// Create agent (SMA-1001): the Server Action and the page /agents/orgs/[org]/agents/new, with the REAL
// session, discovery and clients, a fake agent host and a fake IAM. next/navigation's forbidden() and
// notFound() are MOCKED, so a case asserts the specific call.
import { createElement, type ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { ToastProvider } from '@paigasus/ui';
import { agentPrn } from '../../lib/agent-prn';
import { setRequestCookies } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { forbiddenMock, notFoundMock } = vi.hoisted(() => ({
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  forbidden: forbiddenMock,
  notFound: notFoundMock,
  usePathname: () => '/orgs',
  useRouter: () => ({ push: vi.fn() }),
}));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children) }));

const { createAgentAction } = await import('../../app/(console)/orgs/[org]/agents/actions');
const { default: NewAgentPage } = await import('../../app/(console)/orgs/[org]/agents/new/page');

const ORG = '0190a100-0000-7000-8000-000000000001';
const AGENT = '0190a100-0000-7000-8000-0000000000a1';
const OPTIONS = { models: ['claude-sonnet', 'claude-haiku'], tools: ['memory', 'send_message', 'Bash'], egressAllowDomains: ['*.example.com', 'api.example.org'], gatewayOrgTaken: false };
const INPUT = { orgId: ORG, name: '  Triage agent  ', model: 'claude-sonnet', instructions: 'line 1\nline 2', tools: ['memory'], egressText: '' };

type Sent = { orgPrn: string; name: string; model: string; instructions: string; tools: string[]; context?: unknown; egressDomains?: { domains: string[] } };

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  forbiddenMock.mockClear();
  notFoundMock.mockClear();
  env.agentsHttp.setReachable(true);
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.authoring'] });
  env.agents.registryCalls.length = 0;
  env.iam.setHandlers({});
  env.agents.setHandlers({
    getAgentOptions: () => OPTIONS,
    createAgent: (req) => ({ agent: { agentPrn: agentPrn(ORG, AGENT), orgPrn: req.orgPrn, name: req.name } }),
  });
});
afterEach(() => {
  resetDiscoveryForTest();
});

const sent = (): Sent => env.agents.registryCalls.filter((call) => call.method === 'CreateAgent').at(-1)?.request as Sent;
const creates = (): number => env.agents.registryCalls.filter((call) => call.method === 'CreateAgent').length;
const create = (over: Partial<typeof INPUT> = {}) => createAgentAction({ ...INPUT, ...over });
const refuse = (code: Code, reason: string, metadata?: Record<string, string>): void => {
  env.agents.setHandlers({
    createAgent: () => {
      throw agentsError(code, reason, 'HOST-MESSAGE-4711', metadata);
    },
  });
};

describe('createAgentAction', () => {
  it('sends the PRN, the trimmed name and the domains, with no context policy, and returns the agent id', async () => {
    const result = await create({ egressText: 'a.example.com\nb.example.com' });
    expect(result).toEqual({ kind: 'created', agentId: AGENT });
    expect(sent().orgPrn).toBe(organizationPrn(ORG));
    expect(sent().name).toBe('Triage agent');
    expect(sent().model).toBe('claude-sonnet');
    expect(sent().tools).toEqual(['memory']);
    expect(sent().context).toBeUndefined();
    expect(sent().egressDomains?.domains).toEqual(['a.example.com', 'b.example.com']);
  });

  it('sends no egress message without egress text', async () => {
    await create({ egressText: ' \n\r\n ' });
    expect(sent().egressDomains).toBeUndefined();
  });

  it('splits on LF and CRLF, trims, and drops empty lines and repeats', async () => {
    await create({ egressText: ' a.example.com\r\n\nb.example.com\na.example.com ' });
    expect(sent().egressDomains?.domains).toEqual(['a.example.com', 'b.example.com']);
  });

  it('sends the instructions as they are, with LF only', async () => {
    await create({ instructions: 'line 1\nline 2' });
    expect(sent().instructions).toBe('line 1\nline 2');
  });

  it('accepts a name of 64 code points', async () => {
    expect((await create({ name: '🙂'.repeat(64) })).kind).toBe('created');
    expect(sent().name).toBe('🙂'.repeat(64));
  });

  it.each([
    ['65 code points', '🙂'.repeat(65)],
    ['a control character', 'a\u0007b'],
    ['only spaces', '   '],
  ])('refuses a name with %s, with no call', async (_label, name) => {
    expect(await create({ name })).toEqual({ kind: 'invalid', field: 'name' });
    expect(creates()).toBe(0);
  });

  it('accepts 32768 bytes of instructions, and refuses one more character', async () => {
    expect((await create({ instructions: 'é'.repeat(16_384) })).kind).toBe('created');
    expect(await create({ instructions: 'é'.repeat(16_385) })).toEqual({ kind: 'invalid', field: 'instructions' });
    expect(creates()).toBe(1);
  });

  it('refuses empty instructions, with no call', async () => {
    expect(await create({ instructions: '' })).toEqual({ kind: 'invalid', field: 'instructions' });
    expect(creates()).toBe(0);
  });

  it('accepts 64 different domains and refuses 65, with no call', async () => {
    const domains = (count: number): string => Array.from({ length: count }, (_, i) => `h${String(i)}.example.com`).join('\n');
    expect((await create({ egressText: domains(64) })).kind).toBe('created');
    expect(await create({ egressText: domains(65) })).toEqual({ kind: 'invalid', field: 'egressDomains' });
    expect(creates()).toBe(1);
  });

  it.each([
    ['a string', 'x'],
    ['null', null],
    ['no organization id', { ...INPUT, orgId: 'not-a-uuid' }],
    ['tools that are not a list', { ...INPUT, tools: 'memory' }],
    ['a name that is not text', { ...INPUT, name: 4 }],
  ])('refuses input that is %s, with no call', async (_label, input) => {
    expect(await createAgentAction(input as unknown as typeof INPUT)).toEqual({ kind: 'invalid', field: null });
    expect(creates()).toBe(0);
  });

  it.each([
    ['agent-name-taken', Code.AlreadyExists, undefined, { kind: 'failure', failure: 'name-taken' }],
    ['unknown-model', Code.InvalidArgument, undefined, { kind: 'failure', failure: 'options-changed' }],
    ['unknown-tool', Code.InvalidArgument, undefined, { kind: 'failure', failure: 'options-changed' }],
    ['sandbox-not-configured', Code.FailedPrecondition, undefined, { kind: 'failure', failure: 'options-changed' }],
    // SMA-986: the models come from IAM. A model can change its provider there after the page opened.
    ['model-provider-unsupported', Code.InvalidArgument, { provider: 'openai' }, { kind: 'failure', failure: 'options-changed' }],
    // SMA-1030: a model can change its supported OpenAI API in IAM after the page opened.
    ['model-api-unsupported', Code.InvalidArgument, { model: 'gpt-pro', api_support: 'responses' }, { kind: 'failure', failure: 'model-api-unsupported' }],
    // The host has no model list yet, so it wrote nothing. The same input can pass later.
    ['model-registry-unavailable', Code.Unavailable, undefined, { kind: 'failure', failure: 'other', presentation: 'degraded' }],
    ['gateway-org-taken', Code.FailedPrecondition, undefined, { kind: 'failure', failure: 'gateway-org-taken' }],
    ['forbidden', Code.PermissionDenied, undefined, { kind: 'failure', failure: 'forbidden' }],
    ['store-unavailable', Code.Unavailable, undefined, { kind: 'failure', failure: 'unknown' }],
    ['iam-unavailable', Code.Unavailable, undefined, { kind: 'failure', failure: 'other' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'org_prn' }, { kind: 'failure', failure: 'other' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'name' }, { kind: 'invalid', field: 'name' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'instructions' }, { kind: 'invalid', field: 'instructions' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'tools' }, { kind: 'invalid', field: 'tools' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'egress_domains' }, { kind: 'invalid', field: 'egressDomains' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'model' }, { kind: 'invalid', field: 'model' }],
    // The host answers these when a person lowered the limits of a model in IAM after the page opened.
    ['invalid-agent-field', Code.InvalidArgument, { field: 'compact_at_tokens' }, { kind: 'failure', failure: 'options-changed' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'summary_max_tokens' }, { kind: 'failure', failure: 'options-changed' }],
    ['invalid-agent-field', Code.InvalidArgument, { field: 'overhead_budget_tokens' }, { kind: 'failure', failure: 'options-changed' }],
    ['invalid-token', Code.Unauthenticated, undefined, { kind: 'relogin' }],
  ] as const)('maps %s (%i, %j)', async (reason, code, metadata, expected) => {
    refuse(code, reason, metadata);
    const result = await create();
    expect(result).toMatchObject(expected);
    expect(JSON.stringify(result)).not.toContain('HOST-MESSAGE');
  });

  it('gives `unknown` for a transport error', async () => {
    env.agents.setHandlers({
      createAgent: () => {
        throw new ConnectError('lost', Code.Unavailable);
      },
    });
    expect(await create()).toMatchObject({ kind: 'failure', failure: 'unknown' });
  });

  it('gives `unknown` for an answer with no agent', async () => {
    env.agents.setHandlers({ createAgent: () => ({}) });
    expect(await create()).toMatchObject({ kind: 'failure', failure: 'unknown' });
  });

  it('logs no name, no instructions and no domain', async () => {
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    const log = vi.spyOn(console, 'log').mockReturnValue(undefined);
    const logError = vi.spyOn(console, 'error').mockReturnValue(undefined);
    refuse(Code.InvalidArgument, 'invalid-agent-field', { field: 'name' });
    await create({ name: 'SECRET-NAME', instructions: 'SECRET-TEXT', egressText: 'secret.example.com' });
    const written = JSON.stringify([out.mock.calls, err.mock.calls, log.mock.calls, logError.mock.calls].map((calls) => calls.map(String)));
    vi.restoreAllMocks();
    expect(written).toContain('agents.call_failed');
    expect(written).not.toMatch(/SECRET|secret\.example/);
  });

  it('gives relogin with no session, and calls no host', async () => {
    setRequestCookies({});
    expect(await create()).toEqual({ kind: 'relogin' });
    expect(env.agents.registryCalls).toEqual([]);
  });
});

async function renderPage(org: string = ORG): Promise<string> {
  const element = await NewAgentPage({ params: Promise.resolve({ org }) });
  return renderToStaticMarkup(createElement(ZoneProvider, { zone: 'agents', zones: { agents: '/agents' }, children: createElement(ToastProvider, { children: element }) }));
}

describe('the set of the timer tools', () => {
  it.each(['schedule_follow_up', 'create_schedule'])('refuses %s with no list_timers and cancel_timer, with no call', async (maker) => {
    for (const tools of [[maker], [maker, 'list_timers'], [maker, 'cancel_timer']]) {
      expect(await create({ tools })).toEqual({ kind: 'invalid', field: 'tools' });
    }
    expect(creates()).toBe(0);
  });

  it.each([[['schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer']], [['schedule_follow_up', 'list_timers', 'cancel_timer']], [['list_timers']]])(
    'sends %j to the host',
    async (tools) => {
      expect((await create({ tools })).kind).toBe('created');
      expect(sent().tools).toEqual(tools);
    },
  );
});

describe('the create page', () => {
  it('shows the models in a select and the tools as checkboxes, with none checked', async () => {
    const html = await renderPage();
    expect(html).toContain('<h1');
    expect(html).toContain(`href="/agents/orgs/${ORG}/agents"`);
    expect(html).toContain('<select');
    expect(html).toContain('>claude-sonnet</option>');
    expect(html).toContain('>claude-haiku</option>');
    expect(html.match(/type="checkbox"/g)).toHaveLength(3);
    for (const tool of OPTIONS.tools) expect(html).toContain(`>${tool}</label>`);
    expect(html).not.toContain('checked=""');
    expect(env.agents.registryCalls.map((call) => [call.method, (call.request as { orgPrn: string }).orgPrn])).toEqual([['GetAgentOptions', organizationPrn(ORG)]]);
  });

  // The seven tools of the real host, and one tool that this console does not know.
  const HOST_TOOLS = ['memory', 'send_message', 'Bash', 'schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer', 'future_tool'];
  const TIMER_TOOLS = ['schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer'];
  const RULE = 'To use schedule_follow_up or create_schedule, also select list_timers and cancel_timer.';

  it('does not offer the four timer tools on a host without agents.timers', async () => {
    env.agents.setHandlers({ getAgentOptions: () => ({ ...OPTIONS, tools: HOST_TOOLS }) });
    const html = await renderPage();
    for (const tool of ['memory', 'send_message', 'Bash', 'future_tool']) expect(html).toContain(`>${tool}</label>`);
    for (const tool of TIMER_TOOLS) expect(html).not.toContain(tool);
  });

  it('offers each tool of a host with agents.timers, with the rule of the timer tools', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.authoring', 'agents.timers'] });
    env.agents.setHandlers({ getAgentOptions: () => ({ ...OPTIONS, tools: HOST_TOOLS }) });
    const html = await renderPage();
    for (const tool of HOST_TOOLS) expect(html).toContain(`>${tool}</label>`);
    expect(html).toContain(RULE);
  });

  it('lists the egress patterns when the host has a limit', async () => {
    const html = await renderPage();
    expect(html).toContain('Egress domains (optional), one per line');
    expect(html).toContain('This host permits: *.example.com, api.example.org');
  });

  it('has no egress field when the host has no limit', async () => {
    env.agents.setHandlers({ getAgentOptions: () => ({ ...OPTIONS, egressAllowDomains: [] }) });
    const html = await renderPage();
    expect(html).not.toContain('Egress domains');
    expect(html).not.toContain('This host permits');
  });

  it('has no form with no model', async () => {
    env.agents.setHandlers({ getAgentOptions: () => ({ ...OPTIONS, models: [] }) });
    const html = await renderPage();
    expect(html).toContain('No model is available for this organization. Ask an operator to check the models of the agent host.');
    expect(html).not.toContain('<form');
  });

  it('has no form when another organization uses the models', async () => {
    env.agents.setHandlers({ getAgentOptions: () => ({ ...OPTIONS, gatewayOrgTaken: true }) });
    const html = await renderPage();
    expect(html).toContain('Another organization already uses the models of this host.');
    expect(html).not.toContain('<form');
  });

  it('calls forbidden() when the host refuses the options', async () => {
    env.agents.setHandlers({});
    await expect(renderPage()).rejects.toThrow('called forbidden()');
  });

  it('says that agents are not available, with no call, on a host without agents.authoring', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry'] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('<form');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('says that agents are not available, with no call, on a host without agents.registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.authoring'] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('<form');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('says that agents are not available for an Unimplemented answer', async () => {
    env.agents.setHandlers({
      getAgentOptions: () => {
        throw new ConnectError('no such method', Code.Unimplemented);
      },
    });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('shows the unavailable error state, not the empty state, before the host has a model list', async () => {
    env.agents.setHandlers({
      getAgentOptions: () => {
        throw agentsError(Code.Unavailable, 'model-registry-unavailable', 'HOST-MESSAGE-4711');
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('No model is available');
    expect(html).not.toContain('<form');
    expect(html).not.toContain('HOST-MESSAGE');
  });

  it('shows the error state for an unavailable host', async () => {
    env.agents.setHandlers({
      getAgentOptions: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text');
  });

  it('calls notFound() for a path segment that is not a UUID', async () => {
    await expect(renderPage('not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.registryCalls).toEqual([]);
  });
});
