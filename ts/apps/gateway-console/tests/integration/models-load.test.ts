// SPDX-License-Identifier: Apache-2.0
//
// loadModels and the three Models pages (SMA-1019 spec § 5.2), against the fake IAM with the
// stateful ModelService of @paigasus/console-core/testing.
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { createMayI, organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import type { IamAction } from '@paigasus/console-core';
import { denial, modelWorldHandlers, type FakeIamHandlers, type FakeIamMethod, type ModelWorldSeed } from '@paigasus/console-core/testing';
import type { ServiceState } from '@paigasus/discovery/types';
import { ModelApiSupport, ModelProvider, ModelState, NodeStatus } from '@paigasus/sdk/iam/types';
import { PageError } from '../../app/_components/page-error';
import { apiSupportName, loadModels, type ModelsDeps } from '../../app/(console)/models/load';
import type { ModelScope, ModelsView } from '../../app/(console)/models/view';
import { IDS, callsSince, clientsFor, installSession, scriptedMayI, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { notFoundMock } = vi.hoisted(() => ({
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), notFound: notFoundMock, usePathname: () => '/orgs' }));
// The single-zone map of this tier. One case adds an IAM zone. `beforeEach` sets it.
const zones = vi.hoisted((): { current: Record<string, string> } => ({ current: {} }));
// A second zone in PAIGASUS_ZONES needs a Redis session store, so only the public config is replaced.
vi.mock('../../lib/config', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../lib/config')>()),
  getPublicConfig: () => ({ zones: zones.current }),
}));
vi.mock('next/link', () => ({
  default: ({ href, children, 'aria-current': current }: { href: string; children?: ReactNode; 'aria-current'?: 'page' }) => createElement('a', { href, 'aria-current': current }, children),
}));

import OrganizationModelsPage from '../../app/(console)/orgs/[org]/models/page';
import ProjectModelsPage from '../../app/(console)/orgs/[org]/projects/[project]/models/page';
import TeamModelsPage from '../../app/(console)/orgs/[org]/teams/[team]/models/page';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

beforeEach(async () => {
  await installSession();
  notFoundMock.mockClear();
  zones.current = { gateway: '/gateway' };
});

afterEach(() => {
  resetDiscoveryForTest();
  env.iam.setServiceInfo({ service: 'iam', version: '0.0.0-fake', capabilities: ['iam.authz.cedar', 'iam.audit'] });
});

const ORG = organizationPrn(IDS.orgA);
const TEAM = teamPrn(IDS.orgA, IDS.teamA1);
const PROJECT = projectPrn(IDS.orgA, IDS.projectA1);

const id = (n: number): string => `0190a1f0-0000-7000-8000-${String(n).padStart(12, '0')}`;
const ORG_KEY = id(1);
const TEAM_KEY = id(2);
const ORG_MODEL = id(11);
const ORG_SHADOWED = id(12);
const TEAM_MODEL = id(13);

const SEED: ModelWorldSeed = {
  nodes: { teams: [{ prn: TEAM }], projects: [{ prn: PROJECT, teamPrn: TEAM }] },
  credentials: [
    { id: ORG_KEY, scopePrn: ORG, name: 'anthropic-main', provider: ModelProvider.ANTHROPIC, secret: 'sk-test-0000-x4Qz' },
    { id: TEAM_KEY, scopePrn: TEAM, name: 'openai', provider: ModelProvider.OPENAI_COMPATIBLE, baseUrl: 'https://llm.example.test' },
  ],
  models: [
    { id: ORG_MODEL, scopePrn: ORG, name: 'claude-main', credentialId: ORG_KEY, vendorModel: 'claude-sonnet-5-5', prices: { input: '3', output: '15' } },
    { id: ORG_SHADOWED, scopePrn: ORG, name: 'gpt-main', credentialId: ORG_KEY, vendorModel: 'vendor-a' },
    { id: TEAM_MODEL, scopePrn: TEAM, name: 'gpt-main', credentialId: TEAM_KEY, vendorModel: 'vendor-b' },
  ],
  grants: [
    { modelId: ORG_MODEL, granteePrn: TEAM },
    { modelId: ORG_SHADOWED, granteePrn: TEAM },
    { modelId: ORG_MODEL, granteePrn: PROJECT },
    { modelId: TEAM_MODEL, granteePrn: PROJECT },
  ],
};

const world = (overrides: FakeIamHandlers = {}, seed: ModelWorldSeed = SEED): FakeIamHandlers => ({ ...modelWorldHandlers(seed), ...overrides });

const fail = (error: Error) => () => {
  throw error;
};

function available(service: string, capabilities: readonly string[]): ServiceState {
  return { state: 'available', service, descriptor: { service, version: '1', capabilities }, capabilities };
}

const IAM = available('iam', ['iam.models']);
const GATEWAY = available('gateway', ['gateway.credential.test']);

function deps(over: Partial<ModelsDeps> = {}, allowed: Partial<Record<IamAction, boolean>> = { ManageModels: true, ManageModelGrants: true }): ModelsDeps {
  return {
    models: clientsFor(env.iam).models,
    mayI: scriptedMayI(allowed),
    iam: IAM,
    gateway: GATEWAY,
    ownerNames: { [ORG]: 'Acme', [TEAM]: 'Search team' },
    ...over,
  };
}

const ORG_SCOPE: ModelScope = { kind: 'organization', prn: ORG, writable: true, archived: false };
const TEAM_SCOPE: ModelScope = { kind: 'team', prn: TEAM, writable: true, archived: false };
const PROJECT_SCOPE: ModelScope = { kind: 'project', prn: PROJECT, writable: true, archived: false };

function ok(view: ModelsView): Extract<ModelsView, { kind: 'ok' }> {
  if (view.kind !== 'ok') throw new Error(`expected ok, got ${view.kind}`);
  return view;
}

function rows<T>(section: { kind: string; rows?: readonly T[] } | null): readonly T[] {
  if (section?.kind !== 'ok' || section.rows === undefined) throw new Error('expected an ok section');
  return section.rows;
}

const METHODS: readonly FakeIamMethod[] = ['models.listModelCredentials', 'models.listModels', 'models.listModelGrants', 'models.listAvailableModels'];

/** The ModelService calls of one load, as `<method> <subject>` lines in a stable order. */
function modelCalls(since: ReturnType<typeof callsSince>): string[] {
  return METHODS.flatMap((method) =>
    since(method).map((call) => {
      const request = call.request as { scopePrn?: string; subject?: { case: string; value: string } };
      return `${method} ${request.subject === undefined ? (request.scopePrn ?? '') : `${request.subject.case}=${request.subject.value}`}`;
    }),
  ).sort();
}

describe('loadModels: the calls of each level', () => {
  it('organization: keys, models, grants of the scope and available models', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps(), ORG_SCOPE));

    expect(modelCalls(since)).toEqual([`models.listAvailableModels ${ORG}`, `models.listModelCredentials ${ORG}`, `models.listModelGrants ownerScopePrn=${ORG}`, `models.listModels ${ORG}`].sort());
    expect(view.granted).toBeNull();
  });

  it('team: the same, and the grants to the team', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    await loadModels(deps(), TEAM_SCOPE);

    expect(modelCalls(since)).toEqual(
      [
        `models.listAvailableModels ${TEAM}`,
        `models.listModelCredentials ${TEAM}`,
        `models.listModelGrants granteePrn=${TEAM}`,
        `models.listModelGrants ownerScopePrn=${TEAM}`,
        `models.listModels ${TEAM}`,
      ].sort(),
    );
  });

  it('project: no grants of the scope, and canGrant is false', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps(), PROJECT_SCOPE));

    expect(modelCalls(since)).toEqual(
      [`models.listAvailableModels ${PROJECT}`, `models.listModelCredentials ${PROJECT}`, `models.listModelGrants granteePrn=${PROJECT}`, `models.listModels ${PROJECT}`].sort(),
    );
    expect(view.canGrant).toBe(false);
  });

  it('makes no key call for a person without ManageModels, and names no key', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({}, { ManageModels: false, ManageModelGrants: false }), TEAM_SCOPE));

    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(view.keys).toBeNull();
    expect(view).toMatchObject({ canManage: false, canGrant: false, testable: false });
    expect(rows(view.models)[0]).toMatchObject({ name: 'gpt-main', keyName: null, notUsable: null, provider: 'openai-compatible' });
  });
});

describe('loadModels: the views', () => {
  it('gives the keys as plain data with the models that use them', async () => {
    env.iam.setHandlers(world());
    const view = ok(await loadModels(deps(), ORG_SCOPE));

    expect(rows(view.keys)).toEqual([{ id: ORG_KEY, name: 'anthropic-main', provider: 'anthropic', baseUrl: null, hint: 'x4Qz', active: true, generation: '1', usedBy: ['claude-main', 'gpt-main'] }]);
    expect(rows(view.models)[0]).toEqual({
      id: ORG_MODEL,
      name: 'claude-main',
      provider: 'anthropic',
      vendorModel: 'claude-sonnet-5-5',
      keyId: ORG_KEY,
      keyName: 'anthropic-main',
      active: true,
      notUsable: null,
      maxOutputTokens: 8192,
      contextWindowTokens: 200000,
      prices: { input: '3', output: '15', cacheRead: null, cacheWrite: null },
      grantCount: 2,
      apiSupport: null,
      askStreamUsage: false,
    });
    expect(rows(view.available)[0]).toMatchObject({ name: 'claude-main', ownerLabel: 'own' });
    expect(view).toMatchObject({ canManage: true, canGrant: true, testable: true });
  });

  it('maps the supported API of an OpenAI model and null for Anthropic', async () => {
    const stored = [
      [ModelApiSupport.CHAT_COMPLETIONS, 'chat_completions'],
      [ModelApiSupport.RESPONSES, 'responses'],
      [ModelApiSupport.BOTH, 'both'],
      [undefined, 'both'],
    ] as const;
    for (const [apiSupport, name] of stored) {
      const seed: ModelWorldSeed = { ...SEED, models: SEED.models!.map((m) => (m.id === TEAM_MODEL && apiSupport !== undefined ? { ...m, apiSupport } : m)) };
      env.iam.setHandlers(world({}, seed));
      expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ id: TEAM_MODEL, apiSupport: name });
    }

    env.iam.setHandlers(world());
    expect(rows(ok(await loadModels(deps(), ORG_SCOPE)).models).map((row) => row.apiSupport)).toEqual([null, null]);
    for (const provider of ['anthropic', 'unknown', null] as const) expect(apiSupportName(ModelApiSupport.UNSPECIFIED, provider)).toBeNull();
  });

  it('maps askStreamUsage', async () => {
    for (const askStreamUsage of [true, false]) {
      const seed: ModelWorldSeed = { ...SEED, models: SEED.models!.map((m) => (m.id === TEAM_MODEL ? { ...m, askStreamUsage } : m)) };
      env.iam.setHandlers(world({}, seed));
      expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ id: TEAM_MODEL, askStreamUsage });
    }
    // An older IAM sends no field.
    const listModels = () => ({ models: [{ id: TEAM_MODEL, scopePrn: TEAM, name: 'gpt-main', credentialId: TEAM_KEY, vendorModel: 'vendor-b', state: ModelState.ACTIVE }] });
    env.iam.setHandlers(world({ 'models.listModels': listModels }));
    expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ id: TEAM_MODEL, askStreamUsage: false });
  });

  it.each(['openai', 'openai-compatible', 'anthropic'] as const)('gives no name for a value that this build does not know, for %s', (provider) => {
    expect(apiSupportName(99 as ModelApiSupport, provider)).toBeNull();
  });

  it('marks a row whose stored value this build does not know', async () => {
    // The model world refuses such a value, so this test gives the list itself.
    const listModels = () => ({
      models: [{ id: TEAM_MODEL, scopePrn: TEAM, name: 'gpt-main', credentialId: TEAM_KEY, vendorModel: 'vendor-b', state: ModelState.ACTIVE, apiSupport: 99 as ModelApiSupport }],
    });
    env.iam.setHandlers(world({ 'models.listModels': listModels }));
    expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ id: TEAM_MODEL, apiSupport: null, apiSupportUnknown: true });
  });

  it.each(['openai', 'openai-compatible'] as const)('reads UNSPECIFIED on an %s model as both', (provider) => {
    expect(apiSupportName(ModelApiSupport.UNSPECIFIED, provider)).toBe('both');
  });

  it('shows both for an OpenAI model when IAM sends UNSPECIFIED, as an older IAM does', async () => {
    // No `apiSupport` field: the wire gives UNSPECIFIED.
    const listModels = () => ({ models: [{ id: TEAM_MODEL, scopePrn: TEAM, name: 'gpt-main', credentialId: TEAM_KEY, vendorModel: 'vendor-b', state: ModelState.ACTIVE }] });
    env.iam.setHandlers(world({ 'models.listModels': listModels }));
    expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ id: TEAM_MODEL, apiSupport: 'both' });
  });

  it('gives the granted models of a team with their owner and the reason', async () => {
    env.iam.setHandlers(world());
    const view = ok(await loadModels(deps(), TEAM_SCOPE));

    expect(rows(view.granted)).toEqual([
      { modelId: ORG_MODEL, name: 'claude-main', provider: 'anthropic', ownerLabel: 'from Acme', notUsable: null, statusKnown: true },
      { modelId: ORG_SHADOWED, name: 'gpt-main', provider: 'anthropic', ownerLabel: 'from Acme', notUsable: 'Another model with this name takes its place here.', statusKnown: true },
    ]);
    expect(rows(view.available)).toMatchObject([
      { name: 'claude-main', ownerLabel: 'from Acme' },
      { name: 'gpt-main', ownerLabel: 'own' },
    ]);
  });

  it('names the disabled key of an own model, and only for a person who sees the keys', async () => {
    const seed: ModelWorldSeed = { ...SEED, credentials: SEED.credentials!.map((c) => (c.id === TEAM_KEY ? { ...c, state: ModelState.DISABLED } : c)) };
    env.iam.setHandlers(world({}, seed));
    expect(rows(ok(await loadModels(deps(), TEAM_SCOPE)).models)[0]).toMatchObject({ notUsable: 'The key "openai" is disabled.' });
    expect(rows(ok(await loadModels(deps({}, { ManageModels: false, ManageModelGrants: false }), TEAM_SCOPE)).models)[0]).toMatchObject({ notUsable: 'Not usable now.', keyName: null });
  });

  it.each([
    ['The model is disabled.', { ...SEED, models: SEED.models!.map((m) => (m.id === ORG_MODEL ? { ...m, state: ModelState.DISABLED } : m)) }],
    ['The key of this model is disabled.', { ...SEED, credentials: SEED.credentials!.map((c) => (c.id === ORG_KEY ? { ...c, state: ModelState.DISABLED } : c)) }],
  ] as const)('gives a granted model the reason "%s"', async (reason, seed) => {
    env.iam.setHandlers(world({}, seed));
    const view = ok(await loadModels(deps(), TEAM_SCOPE));
    expect(rows(view.granted)[0]).toMatchObject({ name: 'claude-main', notUsable: reason, statusKnown: true });
  });

  it('says that a disabled own model is disabled, and that it takes the name of a granted model', async () => {
    const seed: ModelWorldSeed = { ...SEED, models: SEED.models!.map((m) => (m.id === TEAM_MODEL ? { ...m, state: ModelState.DISABLED } : m)) };
    env.iam.setHandlers(world({}, seed));
    const view = ok(await loadModels(deps(), TEAM_SCOPE));
    expect(rows(view.models)[0]).toMatchObject({ name: 'gpt-main', active: false, notUsable: 'The model is disabled.' });
    expect(rows(view.granted)[1]).toMatchObject({ name: 'gpt-main', notUsable: 'Another model with this name takes its place here.' });
  });

  it('claims no replaced name for a granted model when the own models did not load', async () => {
    const seed: ModelWorldSeed = { ...SEED, models: SEED.models!.map((m) => (m.id === TEAM_MODEL ? { ...m, state: ModelState.DISABLED } : m)) };
    env.iam.setHandlers(world({ 'models.listModels': fail(denial()) }, seed));
    const view = ok(await loadModels(deps(), TEAM_SCOPE));
    expect(rows(view.granted)[1]).toMatchObject({ name: 'gpt-main', notUsable: 'Not usable now.' });
  });

  it('shows the model id when IAM sends no models list with the grants', async () => {
    const stateful = modelWorldHandlers(SEED);
    env.iam.setHandlers({
      ...stateful,
      'models.listModelGrants': async (req, context) => ({ grants: (await stateful['models.listModelGrants']!(req, context)).grants ?? [] }),
    });
    const view = ok(await loadModels(deps(), TEAM_SCOPE));

    expect(rows(view.granted)).toContainEqual({ modelId: ORG_MODEL, name: ORG_MODEL, provider: null, ownerLabel: '', notUsable: null, statusKnown: false });
  });

  it('gives no controls on a scope that is not writable, and keeps the lists', async () => {
    env.iam.setHandlers(world());
    const view = ok(await loadModels(deps(), { ...ORG_SCOPE, writable: false, archived: true }));

    expect(view).toMatchObject({ canManage: false, canGrant: false, testable: false });
    expect(rows(view.models)).toHaveLength(2);
  });

  it('is testable only with the gateway capability', async () => {
    env.iam.setHandlers(world());
    expect(ok(await loadModels(deps({ gateway: available('gateway', []) }), ORG_SCOPE)).testable).toBe(false);
    const degraded: ServiceState = { ...GATEWAY, state: 'degraded', reason: 'timeout' } as ServiceState;
    expect(ok(await loadModels(deps({ gateway: degraded }), ORG_SCOPE)).testable).toBe(false);
  });
});

const LEVELS = [
  [ORG_SCOPE, 'RestoreOrganization'],
  [TEAM_SCOPE, 'RestoreTeam'],
  [PROJECT_SCOPE, 'RestoreProject'],
] as const;

const archivedScope = (scope: ModelScope): ModelScope => ({ ...scope, writable: false, archived: true });

/** The actions that the loader asked about. */
const asked = (mayI: ReturnType<typeof scriptedMayI>): readonly string[] => mayI.asked.map(([action]) => action);

// On an archived node IAM answers false to ManageModels for each person (forbid-archived-writes). The
// restore actions are exempt from that policy, so they show who administers the node.
describe('loadModels: the keys of an archived level', () => {
  it.each(LEVELS)('shows them, with no controls, to a person who can restore: %o', async (scope, restore) => {
    env.iam.setHandlers(world());
    const mayI = scriptedMayI({ [restore]: true });
    const view = ok(await loadModels(deps({ mayI }), archivedScope(scope)));

    expect(mayI.asked).toContainEqual([restore, scope.prn]);
    expect(view.keys?.kind).toBe('ok');
    expect(view).toMatchObject({ canManage: false, canGrant: false, testable: false });
  });

  it.each(LEVELS)('makes no key call for a person who cannot restore: %o', async (scope, restore) => {
    env.iam.setHandlers(world());
    const mayI = scriptedMayI({});
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({ mayI }), archivedScope(scope)));

    expect(asked(mayI)).toContain(restore);
    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(view.keys).toBeNull();
  });

  it.each([
    ['an active node', TEAM_SCOPE],
    ['a node with an unknown status', { ...TEAM_SCOPE, writable: false }],
  ] as const)('asks no restore question for %s', async (_, scope) => {
    env.iam.setHandlers(world());
    const mayI = scriptedMayI({ RestoreTeam: true });
    const since = callsSince(env.iam);
    await loadModels(deps({ mayI }), scope);

    expect(asked(mayI)).not.toContain('RestoreTeam');
    expect(since('models.listModelCredentials')).toHaveLength(0);
  });
});

// C10: the key read fails CLOSED. These tests use the real createMayI, which answers true to a control
// question that it cannot ask.
describe('loadModels: the keys when the permission question has no answer', () => {
  const ME = 'prn:pgs:iam:::principal/0190a1f9-0000-7000-8000-000000000001';
  const realMayI = (principalPrn: string | null) => createMayI({ authz: clientsFor(env.iam).authz, principalPrn, logger: { appEvent: vi.fn() } });
  const failedQuestion = fail(denial({ code: Code.Internal, reason: 'internal' }));
  const KEY_DATA = ['anthropic-main', 'x4Qz', 'llm.example.test', 'project-key'];

  it.each([
    ['an active organization', ORG_SCOPE],
    ['an active team', TEAM_SCOPE],
    ['an archived organization', archivedScope(ORG_SCOPE)],
    ['an archived team', archivedScope(TEAM_SCOPE)],
  ])('reads no key at %s when IsAuthorized fails', async (_label, scope) => {
    env.iam.setHandlers(world({ 'authz.isAuthorized': failedQuestion }));
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({ mayI: realMayI(ME) }), scope));

    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(view.keys).toBeNull();
    for (const text of KEY_DATA) expect(JSON.stringify(view)).not.toContain(text);
    // The control rule does not change: it fails open, and IAM decides each write.
    expect(view.canManage).toBe(scope.writable);
    // One question for the controls and for the read, not two.
    expect(since('authz.isAuthorized').filter((call) => (call.request as { action: string }).action === 'ManageModels')).toHaveLength(1);
  });

  it.each([
    ['an active team', TEAM_SCOPE],
    ['an archived team', archivedScope(TEAM_SCOPE)],
  ])('reads no key at %s when the principal is not known', async (_label, scope) => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({ mayI: realMayI(null) }), scope));

    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(view.keys).toBeNull();
    for (const text of KEY_DATA) expect(JSON.stringify(view)).not.toContain(text);
  });

  it('reads no key at an archived team when only the restore question fails', async () => {
    env.iam.setHandlers(
      world({
        'authz.isAuthorized': (req) => {
          if (req.action === 'RestoreTeam') throw denial({ code: Code.Internal, reason: 'internal' });
          return { allowed: false, determiningPolicies: [], reason: '' };
        },
      }),
    );
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({ mayI: realMayI(ME) }), archivedScope(TEAM_SCOPE)));

    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(view.keys).toBeNull();
  });

  it.each([
    [true, 1],
    [false, 0],
  ])('keeps the rule for a clear answer: allowed %s gives %s key call', async (allowed, calls) => {
    env.iam.setHandlers(world({ 'authz.isAuthorized': () => ({ allowed, determiningPolicies: [], reason: '' }) }));
    const since = callsSince(env.iam);
    const view = ok(await loadModels(deps({ mayI: realMayI(ME) }), TEAM_SCOPE));

    expect(since('models.listModelCredentials')).toHaveLength(calls);
    expect(view.keys === null).toBe(!allowed);
  });
});

describe('loadModels: parallel reads', () => {
  it('has each list call in flight before one of them answers', async () => {
    const stateful = modelWorldHandlers(SEED);
    let arrived = 0;
    let release: () => void = () => undefined;
    const all = new Promise<void>((resolve) => (release = resolve));
    // A call that waits alone for 1 s fails, so a sequential loader gives section errors.
    const gate = async (): Promise<void> => {
      arrived += 1;
      if (arrived === 5) release();
      await Promise.race([all, new Promise((_, reject) => setTimeout(() => reject(denial({ code: Code.Internal, reason: 'internal' })), 1000))]);
    };
    env.iam.setHandlers(
      Object.fromEntries(
        METHODS.map((method) => [
          method,
          async (request: never, context: never) => {
            await gate();
            return (stateful[method] as (req: never, ctx: never) => unknown)(request, context);
          },
        ]),
      ),
    );

    const view = ok(await loadModels(deps(), TEAM_SCOPE));

    expect(arrived).toBe(5);
    for (const section of ['keys', 'models', 'granted', 'available'] as const) expect(view[section]?.kind).toBe('ok');
  });
});

describe('loadModels: failures', () => {
  it.each([
    ['models.listModelCredentials', 'keys'],
    ['models.listModels', 'models'],
    ['models.listAvailableModels', 'available'],
  ] as const)('a denied %s leaves the other sections', async (method, name) => {
    env.iam.setHandlers(world({ [method]: fail(denial()) }));
    const view = ok(await loadModels(deps(), ORG_SCOPE));

    for (const section of ['keys', 'models', 'available'] as const) expect(view[section]?.kind).toBe(section === name ? 'denied' : 'ok');
  });

  it('a failed list of the grants to the team is the error of that section', async () => {
    const stateful = modelWorldHandlers(SEED);
    env.iam.setHandlers({
      ...stateful,
      'models.listModelGrants': (req, context) => {
        if (req.subject.case === 'granteePrn') throw denial({ code: Code.Internal, reason: 'internal' });
        return stateful['models.listModelGrants']!(req, context);
      },
    });
    const view = ok(await loadModels(deps(), TEAM_SCOPE));

    expect(view.granted?.kind).toBe('error');
    expect(view.models.kind).toBe('ok');
  });

  it('a failed list of the grants of the scope gives no grant count', async () => {
    env.iam.setHandlers(world({ 'models.listModelGrants': fail(denial()) }));
    const view = ok(await loadModels(deps(), ORG_SCOPE));
    expect(rows(view.models)[0]).toMatchObject({ grantCount: null });
  });

  it('a failed list of available models claims no reason', async () => {
    env.iam.setHandlers(world({ 'models.listAvailableModels': fail(denial()) }));
    const view = ok(await loadModels(deps(), TEAM_SCOPE));
    expect(rows(view.models)[0]).toMatchObject({ notUsable: null });
    expect(rows(view.granted)[0]).toMatchObject({ notUsable: null, statusKnown: false });
  });

  it('is denied when each section is denied', async () => {
    env.iam.setHandlers(Object.fromEntries(METHODS.map((method) => [method, fail(denial())])));
    expect(await loadModels(deps(), TEAM_SCOPE)).toEqual({ kind: 'denied' });
  });

  it('is off for an IAM without iam.models, with no ModelService call', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    expect(await loadModels(deps({ iam: available('iam', ['iam.authz.cedar']) }), ORG_SCOPE)).toEqual({ kind: 'off' });
    expect(modelCalls(since)).toEqual([]);
  });

  it('is degraded for a degraded IAM, with no ModelService call', async () => {
    env.iam.setHandlers(world());
    const since = callsSince(env.iam);
    const degraded = { ...IAM, state: 'degraded', reason: 'timeout' } as ServiceState;
    expect(await loadModels(deps({ iam: degraded }), ORG_SCOPE)).toEqual({ kind: 'degraded' });
    expect(modelCalls(since)).toEqual([]);
  });
});

const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const ARCHIVED_PARENT = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED };

function pageWorld(lifecycle = ACTIVE, overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return world({
    'tenancy.getOrganization': () => ({ organization: { prn: ORG, slug: 'acme', name: 'Acme', ...lifecycle } }),
    'tenancy.getTeam': () => ({ team: { prn: TEAM, orgPrn: ORG, slug: 'search', name: 'Search team', ...lifecycle } }),
    'tenancy.getProject': () => ({ project: { prn: PROJECT, teamPrn: TEAM, orgPrn: ORG, slug: 'gw', name: 'Gateway project', ...lifecycle } }),
    ...overrides,
  });
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ToastProvider, null, createElement(ZoneProvider, { zone: 'gateway', zones: zones.current, children: element })));
}

const PAGES = {
  organization: () => OrganizationModelsPage({ params: Promise.resolve({ org: IDS.orgA }) }),
  team: () => TeamModelsPage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1 }) }),
  project: () => ProjectModelsPage({ params: Promise.resolve({ org: IDS.orgA, project: IDS.projectA1 }) }),
};

const PATHS = {
  organization: `/orgs/${IDS.orgA}`,
  team: `/orgs/${IDS.orgA}/teams/${IDS.teamA1}`,
  project: `/orgs/${IDS.orgA}/projects/${IDS.projectA1}`,
};

describe('the Models pages', () => {
  const iamWithModels = () => env.iam.setServiceInfo({ service: 'iam', version: '0.0.0-fake', capabilities: ['iam.authz.cedar', 'iam.models'] });

  const expectModelLists = (html: string, level: keyof typeof PATHS): void => {
    expect(html).toContain('data-testid="models-page"');
    expect(html).toContain('data-testid="model-keys"');
    expect(html).toContain('data-testid="models-available"');
    expect(html.includes('data-testid="models-granted"')).toBe(level !== 'organization');
    expect(html).not.toContain('IAM refuses changes to its models.');
  };

  it.each(['team', 'project'] as const)('shows the %s page with the Models tab current', async (level) => {
    iamWithModels();
    env.iam.setHandlers(pageWorld());

    const html = render(await PAGES[level]());

    expect(html).toContain(`<a href="${PATHS[level]}/models" aria-current="page">Models</a>`);
    expect(html).toContain(`<a href="${PATHS[level]}">Overview</a>`);
    expect(html.match(/<h1/g)).toHaveLength(1);
    expectModelLists(html, level);
  });

  it('shows the organization page with the title "Models" and no tabs (SMA-1095)', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld());

    const html = render(await PAGES.organization());

    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Models<\/h1>/);
    expect(html).not.toContain('aria-label="Sections"');
    expectModelLists(html, 'organization');
  });

  it('keeps the status badge and "Manage in IAM" in the header of the organization page', async () => {
    zones.current = { gateway: '/gateway', iam: '/iam' };
    iamWithModels();
    env.iam.setHandlers(pageWorld());

    const html = render(await PAGES.organization());

    const badge = /<div data-slot="page-header-badge"[^>]*>([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
    expect(badge).toMatch(/<span data-testid="node-status"[^>]*>Active<\/span>/);
    const actions = /<div data-slot="page-header-actions"[^>]*>([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
    expect(actions).toContain(`href="/iam/orgs/${IDS.orgA}"`);
    expect(actions).toContain('data-testid="manage-in-iam"');
  });

  it('shows the organization slug below the title of the organization page', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld());

    const html = render(await PAGES.organization());

    const meta = /<div data-slot="page-header-meta"[^>]*>([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
    expect(meta).toBe('<p>acme</p>');
  });

  it('shows the "Team: X" line in the header of the project page', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld());

    const html = render(await PAGES.project());

    const meta = /<div data-slot="page-header-meta"[^>]*>([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
    expect(meta).toMatch(/<p data-testid="project-team"[^>]*>Team: Search team<\/p>/);
  });

  it('shows the breadcrumbs of a project with its organization and team', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld());
    const html = render(await PAGES.project());
    expect(html).toContain('<a href="/overview"><span class="[unicode-bidi:isolate]">Home</span></a>');
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}"><span class="[unicode-bidi:isolate]">Acme</span></a>`);
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}"><span class="[unicode-bidi:isolate]">Search team</span></a>`);
  });

  const PROJECT_KEY = id(3);
  const ARCHIVED_SEED: ModelWorldSeed = {
    ...SEED,
    nodes: { organizations: [{ prn: ORG, archived: true }], teams: [{ prn: TEAM }], projects: [{ prn: PROJECT, teamPrn: TEAM }] },
    credentials: [...SEED.credentials!, { id: PROJECT_KEY, scopePrn: PROJECT, name: 'project-key', provider: ModelProvider.ANTHROPIC }],
    models: [...SEED.models!, { id: id(14), scopePrn: PROJECT, name: 'project-model', credentialId: PROJECT_KEY, vendorModel: 'vendor-c' }],
  };
  // What the real IAM answers to an administrator on an archived node: forbid-archived-writes refuses
  // each write action, and a restore and a read stay permitted.
  const archivedWorld = (restore: boolean): FakeIamHandlers => ({
    ...pageWorld(ARCHIVED_PARENT),
    ...modelWorldHandlers(ARCHIVED_SEED),
    'authz.isAuthorized': (req) => ({ allowed: req.action.startsWith('Restore') && restore, determiningPolicies: [], reason: '' }),
  });
  const LISTS = {
    organization: { key: 'anthropic-main', model: 'claude-main', granted: 0 },
    team: { key: 'openai', model: 'gpt-main', granted: 2 },
    project: { key: 'project-key', model: 'project-model', granted: 2 },
  };
  const count = (html: string, testId: string): number => html.split(`data-testid="${testId}"`).length - 1;

  it.each(['organization', 'team', 'project'] as const)('shows the lists of an archived %s to its administrator, with no controls', async (level) => {
    iamWithModels();
    env.iam.setHandlers(archivedWorld(true));

    const html = render(await PAGES[level]());

    expect(html).toContain(`This ${level} is archived, or a level above it is. IAM refuses changes to its models.`);
    expect(html).toContain('data-testid="model-keys"');
    expect(html).toContain(LISTS[level].key);
    expect(html).toContain(LISTS[level].model);
    expect(count(html, 'model-key-row')).toBe(1);
    expect(count(html, 'granted-row')).toBe(LISTS[level].granted);
    expect(count(html, 'model-row')).toBeGreaterThan(0);
    // A sort button in a column header changes nothing in IAM, so it is not a control here.
    expect(html.replace(/<th[\s\S]*?<\/th>/g, '')).not.toContain('<button');
  });

  it('shows no keys of an archived team to a person who cannot restore it', async () => {
    iamWithModels();
    env.iam.setHandlers(archivedWorld(false));
    const html = render(await PAGES.team());
    expect(html).not.toContain('data-testid="model-keys"');
    expect(html).toContain('data-testid="models"');
  });

  it('shows no key and a true text when IAM does not answer the question about the rights', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld(ACTIVE, { 'authz.isAuthorized': fail(denial({ code: Code.Internal, reason: 'internal' })) }));
    const since = callsSince(env.iam);

    const html = render(await PAGES.team());

    expect(since('models.listModelCredentials')).toHaveLength(0);
    expect(html).not.toContain('data-testid="model-keys"');
    expect(html).not.toContain('llm.example.test');
    expect(html).not.toContain('No vendor key here.');
    expect(html).not.toContain('Add a key first.');
    expect(html).toContain('The keys did not load, so you cannot add or edit a model. Reload the page.');
  });

  it('shows only the off text for an IAM without iam.models', async () => {
    env.iam.setHandlers(pageWorld());
    const html = render(await PAGES.organization());
    expect(html).toContain('Models are not enabled on this IAM. IAM has no gateway public key. An operator must set it. See section 3.1 of the model credentials runbook.');
    expect(html).not.toContain('data-testid="models-available"');
  });

  it('shows a section error in one section and keeps the page', async () => {
    iamWithModels();
    env.iam.setHandlers(pageWorld(ACTIVE, { 'models.listModels': fail(denial({ code: Code.Internal, reason: 'internal' })) }));
    const html = render(await PAGES.organization());
    expect(html).toContain('data-testid="section-error"');
    expect(html).toContain('data-testid="models-available"');
  });

  it('returns the page error for a denied node', async () => {
    env.iam.setHandlers(pageWorld(ACTIVE, { 'tenancy.getProject': fail(denial()) }));
    expect((await PAGES.project()).type).toBe(PageError);
  });

  it('calls notFound() for a segment that is not a UUID', async () => {
    env.iam.setHandlers(pageWorld());
    await expect(TeamModelsPage({ params: Promise.resolve({ org: IDS.orgA, team: 'search' }) })).rejects.toThrow('called notFound()');
  });
});
