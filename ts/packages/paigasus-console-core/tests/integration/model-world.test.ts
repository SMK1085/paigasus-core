// SPDX-License-Identifier: Apache-2.0
//
// SMA-1019. The stateful ModelService fake (testing/model-world.ts). Each rule here is a rule of the
// real IAM (rs/crates/services/paigasus-iam/src/application/models/). The calls go through the real
// client and the real fake server, so the test also proves that IamClients carries `models`.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { disposeTransports } from '@paigasus/sdk/iam';
import { ModelApiSupport, ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { createIamClients, type IamClients } from '../../src/iam-clients';
import { denial, errorInfoOf, modelWorldHandlers, startFakeIam, type FakeIam, type ModelWorldSeed } from '../../testing/index';

const ORG_ID = '0190a100-0000-7000-8000-000000000001';
const OTHER_ORG_ID = '0190a100-0000-7000-8000-000000000002';
const ORG = `prn:pgs:iam:::organization/${ORG_ID}`;
const TEAM = `prn:pgs:iam::${ORG_ID}:team/0190a1b2-0000-7000-8000-000000000001`;
const TEAM_2 = `prn:pgs:iam::${ORG_ID}:team/0190a1b2-0000-7000-8000-000000000002`;
const PROJECT = `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-000000000001`;
const PROJECT_2 = `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-000000000002`;
const UNKNOWN_PROJECT = `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-0000000000ff`;
const OTHER_TEAM = `prn:pgs:iam::${OTHER_ORG_ID}:team/0190a1b2-0000-7000-8000-000000000009`;

const NODES = {
  teams: [{ prn: TEAM }, { prn: TEAM_2 }, { prn: OTHER_TEAM }],
  projects: [
    { prn: PROJECT, teamPrn: TEAM },
    { prn: PROJECT_2, teamPrn: TEAM_2 },
  ],
};

// Not a vendor key. The fake checks the form of a secret only, not the vendor.
const SECRET = 'fake-test-value-0001';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

/** Scripts a new world and gives a client of it. */
function world(seed: ModelWorldSeed = {}): { clients: IamClients; handlers: ReturnType<typeof modelWorldHandlers> } {
  const handlers = modelWorldHandlers({ nodes: NODES, ...seed });
  iam.setHandlers(handlers);
  return { clients: createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-models' }), handlers };
}

type Failure = { code: Code; reason: string; metadata: Record<string, string> };

async function failureOf(call: Promise<unknown>): Promise<Failure> {
  const error = await call.then(
    () => {
      throw new Error('the call did not fail');
    },
    (e: unknown) => e,
  );
  const info = errorInfoOf(error);
  if (info === null) throw new Error(`no ErrorInfo: ${String(error)}`);
  return { code: ConnectError.from(error).code, reason: info.reason, metadata: info.metadata };
}

const keyRequest = (over: Record<string, unknown> = {}): Parameters<IamClients['models']['putModelCredential']>[0] => ({
  scopePrn: ORG,
  name: 'Primary',
  provider: ModelProvider.ANTHROPIC,
  state: ModelState.ACTIVE,
  secret: { source: { case: 'value', value: SECRET } },
  ...over,
});

const modelRequest = (credentialId: string, over: Record<string, unknown> = {}): Parameters<IamClients['models']['putModel']>[0] => ({
  scopePrn: ORG,
  name: 'sonnet',
  credentialId,
  vendorModel: 'claude-sonnet-5-5',
  state: ModelState.ACTIVE,
  maxOutputTokens: 8000,
  contextWindowTokens: 200_000,
  ...over,
});

async function addKey(clients: IamClients, over: Record<string, unknown> = {}): Promise<string> {
  const answer = await clients.models.putModelCredential(keyRequest(over));
  return answer.credential!.id;
}

async function addModel(clients: IamClients, credentialId: string, over: Record<string, unknown> = {}): Promise<string> {
  const answer = await clients.models.putModel(modelRequest(credentialId, over));
  return answer.model!.id;
}

const available = async (clients: IamClients, scopePrn: string): Promise<string[]> => (await clients.models.listAvailableModels({ scopePrn })).models.map((m) => `${m.name}@${m.ownerScopePrn}`);

describe('vendor keys', () => {
  let clients: IamClients;
  let secrets: ReadonlyMap<string, string>;
  beforeEach(() => {
    const made = world();
    clients = made.clients;
    secrets = made.handlers.secrets;
  });

  it('a put is visible in the list, with a hint and no secret', async () => {
    const put = await clients.models.putModelCredential(keyRequest());
    expect(put.created).toBe(true);

    const listed = await clients.models.listModelCredentials({ scopePrn: ORG });

    expect(listed.credentials).toHaveLength(1);
    expect(listed.credentials[0]).toMatchObject({ name: 'Primary', scopePrn: ORG, provider: ModelProvider.ANTHROPIC, secretHint: '0001', generation: 1n });
    expect(secrets.get(listed.credentials[0]!.id)).toBe(SECRET);
    expect(JSON.stringify([put, listed], (_k, v: unknown) => (typeof v === 'bigint' ? String(v) : v))).not.toContain(SECRET);
    expect((await clients.models.listModelCredentials({ scopePrn: TEAM })).credentials).toEqual([]);
  });

  it('a new key needs a secret, and a secret has a form', async () => {
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: undefined })))).resolves.toMatchObject({ reason: 'model-field-invalid', metadata: { field: 'secret' } });
    for (const value of ['', ' leading', 'trailing ', 'line\nbreak']) {
      await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: { source: { case: 'value', value } } })))).resolves.toMatchObject({
        reason: 'model-field-invalid',
        metadata: { field: 'secret' },
      });
    }
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: { source: { case: 'value', value: 'a'.repeat(8193) } } })))).resolves.toMatchObject({
      reason: 'model-secret-too-large',
      metadata: { field: 'secret' },
    });
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: {} })))).resolves.toMatchObject({ reason: 'model-credential-source-unsupported', metadata: { field: 'secret' } });
    expect((await clients.models.listModelCredentials({ scopePrn: ORG })).credentials).toEqual([]);
  });

  it('a put with a secret on an existing name is refused', async () => {
    await addKey(clients);
    await expect(failureOf(clients.models.putModelCredential(keyRequest()))).resolves.toMatchObject({ code: Code.InvalidArgument, reason: 'model-field-invalid', metadata: { field: 'secret' } });
  });

  it('a key name compares without case', async () => {
    const id = await addKey(clients);
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ name: 'PRIMARY' })))).resolves.toMatchObject({ code: Code.AlreadyExists, reason: 'model-duplicate-name' });
    // With the id, a change of the case of the name is a rename.
    const renamed = await clients.models.putModelCredential(keyRequest({ name: 'PRIMARY', id, secret: undefined }));
    expect(renamed).toMatchObject({ created: false, credential: { id, name: 'PRIMARY', generation: 1n } });
    // A delete finds the key with any case.
    expect((await clients.models.deleteModelCredential({ scopePrn: ORG, name: 'primary' })).deleted).toBe(true);
    expect((await clients.models.deleteModelCredential({ scopePrn: ORG, name: 'primary' })).deleted).toBe(false);
  });

  it('a put with a changed base URL or provider is refused', async () => {
    await addKey(clients, { baseUrl: 'https://proxy.example.test' });
    for (const over of [{ baseUrl: 'https://other.example.test' }, { baseUrl: undefined }, { baseUrl: 'https://proxy.example.test', provider: ModelProvider.OPENAI }]) {
      await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: undefined, ...over })))).resolves.toMatchObject({
        reason: 'model-base-url-invalid',
        metadata: { field: 'base_url' },
      });
    }
    // The stored form of the same URL is not a change.
    const same = await clients.models.putModelCredential(keyRequest({ secret: undefined, baseUrl: 'https://proxy.example.test/', state: ModelState.DISABLED }));
    expect(same.credential).toMatchObject({ baseUrl: 'https://proxy.example.test/', state: ModelState.DISABLED });
  });

  it('holds the URL rules', async () => {
    for (const baseUrl of ['https://h.example.test/v1', 'https://h.example.test/api/v1/', 'ftp://h.example.test', 'https://u:p@h.example.test', 'https://h.example.test?a=1', 'no url']) {
      await expect(failureOf(clients.models.putModelCredential(keyRequest({ baseUrl })))).resolves.toMatchObject({ reason: 'model-base-url-invalid', metadata: { field: 'base_url' } });
    }
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ provider: ModelProvider.OPENAI_COMPATIBLE })))).resolves.toMatchObject({ reason: 'model-base-url-invalid' });
  });

  it('a replace gives a new secret, a new generation and the new base URL', async () => {
    const id = await addKey(clients);
    const answer = await clients.models.replaceModelCredentialSecret({
      scopePrn: ORG,
      name: 'primary',
      secret: { source: { case: 'value', value: 'fake-test-value-0002' } },
      provider: ModelProvider.OPENAI_COMPATIBLE,
      baseUrl: 'https://proxy.example.test',
    });
    expect(answer.credential).toMatchObject({ id, generation: 2n, secretHint: '0002', baseUrl: 'https://proxy.example.test/', provider: ModelProvider.OPENAI_COMPATIBLE });
    expect(secrets.get(id)).toBe('fake-test-value-0002');
    await expect(
      failureOf(clients.models.replaceModelCredentialSecret({ scopePrn: ORG, name: 'primary', secret: { source: { case: 'value', value: SECRET } }, clearBaseUrl: true })),
    ).resolves.toMatchObject({
      reason: 'model-base-url-invalid',
    });
    await expect(failureOf(clients.models.replaceModelCredentialSecret({ scopePrn: ORG, name: 'none', secret: { source: { case: 'value', value: SECRET } } }))).resolves.toMatchObject({
      code: Code.NotFound,
      reason: 'model-credential-not-found',
    });
  });

  it('a delete of a used key names the models', async () => {
    const id = await addKey(clients);
    await addModel(clients, id, { name: 'zeta' });
    await addModel(clients, id, { name: 'alpha' });
    await expect(failureOf(clients.models.deleteModelCredential({ scopePrn: ORG, name: 'Primary' }))).resolves.toMatchObject({
      code: Code.FailedPrecondition,
      reason: 'model-credential-in-use',
      metadata: { models: 'alpha,zeta' },
    });
    expect(secrets.has(id)).toBe(true);
    await clients.models.deleteModel({ scopePrn: ORG, name: 'alpha' });
    await clients.models.deleteModel({ scopePrn: ORG, name: 'zeta' });
    expect((await clients.models.deleteModelCredential({ scopePrn: ORG, name: 'Primary' })).deleted).toBe(true);
    expect(secrets.has(id)).toBe(false);
    expect((await clients.models.listModelCredentials({ scopePrn: ORG })).credentials).toEqual([]);
  });

  it('refuses a rename to the name of another key, and an id that the scope does not hold', async () => {
    const first = await addKey(clients);
    await addKey(clients, { name: 'second' });
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ id: first, name: 'SECOND', secret: undefined })))).resolves.toMatchObject({
      code: Code.AlreadyExists,
      reason: 'model-duplicate-name',
    });
    // The id of an org key is not an id of the team.
    for (const over of [{ id: '0190a100-0000-7000-8000-0000000000aa' }, { id: first, scopePrn: TEAM }]) {
      await expect(failureOf(clients.models.putModelCredential(keyRequest({ secret: undefined, ...over })))).resolves.toMatchObject({ code: Code.NotFound, reason: 'model-credential-not-found' });
    }
  });

  it('a replace needs a secret, and takes one change of the base URL only', async () => {
    await addKey(clients);
    await expect(failureOf(clients.models.replaceModelCredentialSecret({ scopePrn: ORG, name: 'Primary' }))).resolves.toMatchObject({
      reason: 'missing-required-field',
      metadata: { field: 'secret' },
    });
    const both = { scopePrn: ORG, name: 'Primary', secret: { source: { case: 'value' as const, value: SECRET } }, baseUrl: 'https://proxy.example.test', clearBaseUrl: true };
    await expect(failureOf(clients.models.replaceModelCredentialSecret(both))).resolves.toMatchObject({ reason: 'mutually-exclusive-fields', metadata: { field: 'base_url' } });
    expect((await clients.models.listModelCredentials({ scopePrn: ORG })).credentials[0]).toMatchObject({ generation: 1n });
  });

  it('refuses an unknown scope, and a PRN that is not the stored PRN', async () => {
    await expect(failureOf(clients.models.listModelCredentials({ scopePrn: UNKNOWN_PROJECT }))).resolves.toMatchObject({ code: Code.NotFound, reason: 'not-found' });
    const wrongOrg = PROJECT.replace(ORG_ID, OTHER_ORG_ID);
    await expect(failureOf(clients.models.listModelCredentials({ scopePrn: wrongOrg }))).resolves.toMatchObject({ reason: 'prn-mismatch' });
    await expect(failureOf(clients.models.listModelCredentials({ scopePrn: '' }))).resolves.toMatchObject({ reason: 'missing-required-field', metadata: { field: 'scope_prn' } });
    await expect(failureOf(clients.models.listModelCredentials({ scopePrn: 'nonsense' }))).resolves.toMatchObject({ reason: 'invalid-prn' });
  });
});

describe('models', () => {
  it('a second put with the same name replaces the model, and a name keeps its case', async () => {
    const { clients } = world();
    const key = await addKey(clients);
    const first = await clients.models.putModel(modelRequest(key, { prices: { input: '3.500000', output: '0' } }));
    expect(first.created).toBe(true);
    expect(first.model?.prices).toMatchObject({ input: '3.5', output: '0' });
    expect(first.model?.prices?.cacheRead).toBeUndefined();

    const second = await clients.models.putModel(modelRequest(key, { vendorModel: 'claude-opus-5-5' }));
    expect(second).toMatchObject({ created: false, model: { id: first.model!.id, vendorModel: 'claude-opus-5-5' } });
    const other = await clients.models.putModel(modelRequest(key, { name: 'Sonnet' }));
    expect(other.created).toBe(true);
    expect((await clients.models.listModels({ scopePrn: ORG })).models.map((m) => m.name)).toEqual(['Sonnet', 'sonnet']);
  });

  it('holds the field rules, and uses a key of its own scope only', async () => {
    const { clients } = world();
    const key = await addKey(clients);
    const bad: [Record<string, unknown>, string, string?][] = [
      [{ name: 'scripted' }, 'model-name-invalid', 'name'],
      [{ name: '-x' }, 'model-name-invalid', 'name'],
      [{ vendorModel: 'a b' }, 'model-field-invalid', 'vendor_model'],
      [{ maxOutputTokens: 0 }, 'model-field-invalid', 'max_output_tokens'],
      [{ maxOutputTokens: 10, contextWindowTokens: 11 }, 'model-field-invalid', 'context_window_tokens'],
      [{ prices: { cacheWrite: '01' } }, 'model-field-invalid', 'prices.cache_write'],
      [{ credentialId: 'x' }, 'invalid-uuid', 'credential_id'],
      [{ credentialId: '0190a100-0000-7000-8000-0000000000aa' }, 'model-credential-not-found'],
      [{ scopePrn: TEAM }, 'model-credential-scope-mismatch'],
      [{ state: ModelState.UNSPECIFIED }, 'missing-required-field', 'state'],
    ];
    for (const [over, reason, field] of bad) {
      const failure = await failureOf(clients.models.putModel(modelRequest(key, over)));
      expect(failure.reason, JSON.stringify(over)).toBe(reason);
      expect(failure.metadata['field'], JSON.stringify(over)).toBe(field);
    }
    expect((await clients.models.listModels({ scopePrn: ORG })).models).toEqual([]);
  });

  it('a delete of a model removes its grants', async () => {
    const { clients } = world();
    const id = await addModel(clients, await addKey(clients));
    await clients.models.putModelGrant({ modelId: id, granteePrn: TEAM });

    expect((await clients.models.deleteModel({ scopePrn: ORG, name: 'SONNET' })).deleted).toBe(false);
    expect((await clients.models.deleteModel({ scopePrn: ORG, name: 'sonnet' })).deleted).toBe(true);

    const grants = await clients.models.listModelGrants({ subject: { case: 'granteePrn', value: TEAM } });
    expect(grants.grants).toEqual([]);
    await expect(failureOf(clients.models.listModelGrants({ subject: { case: 'modelId', value: id } }))).resolves.toMatchObject({ reason: 'not-found' });
  });
});

describe('the supported OpenAI API of a model (SMA-1030)', () => {
  let clients: IamClients;
  beforeEach(() => {
    clients = world().clients;
  });

  const listed = async (): Promise<ModelApiSupport[]> => (await clients.models.listModels({ scopePrn: ORG })).models.map((m) => m.apiSupport);

  it('reads BOTH for an OpenAI model with no stored value', async () => {
    const openai = await addKey(clients, { provider: ModelProvider.OPENAI });
    const compatible = await addKey(clients, { name: 'second', provider: ModelProvider.OPENAI_COMPATIBLE, baseUrl: 'https://llm.example.test' });
    const put = await clients.models.putModel(modelRequest(openai, { name: 'a' }));
    expect(put.model?.apiSupport).toBe(ModelApiSupport.BOTH);
    await addModel(clients, compatible, { name: 'b' });

    expect(await listed()).toEqual([ModelApiSupport.BOTH, ModelApiSupport.BOTH]);
    expect((await clients.models.listAvailableModels({ scopePrn: ORG })).models.map((m) => m.apiSupport)).toEqual([ModelApiSupport.BOTH, ModelApiSupport.BOTH]);
  });

  it('keeps the stored value when a put leaves the field out', async () => {
    const key = await addKey(clients, { provider: ModelProvider.OPENAI });
    await addModel(clients, key, { apiSupport: ModelApiSupport.RESPONSES });
    const updated = await clients.models.putModel(modelRequest(key, { vendorModel: 'other' }));
    expect(updated).toMatchObject({ created: false, model: { apiSupport: ModelApiSupport.RESPONSES } });
    expect((await clients.models.listAvailableModels({ scopePrn: ORG })).models.map((m) => m.apiSupport)).toEqual([ModelApiSupport.RESPONSES]);

    // UNSPECIFIED is a value that is set: it removes the stored value.
    await addModel(clients, key, { apiSupport: ModelApiSupport.UNSPECIFIED });
    expect(await listed()).toEqual([ModelApiSupport.BOTH]);
  });

  it('refuses a set value on an Anthropic key with model-field-invalid (api_support)', async () => {
    const key = await addKey(clients);
    for (const apiSupport of [ModelApiSupport.CHAT_COMPLETIONS, ModelApiSupport.RESPONSES, ModelApiSupport.BOTH]) {
      await expect(failureOf(clients.models.putModel(modelRequest(key, { apiSupport })))).resolves.toMatchObject({
        code: Code.InvalidArgument,
        reason: 'model-field-invalid',
        metadata: { field: 'api_support' },
      });
    }
    expect(await listed()).toEqual([]);
    expect((await clients.models.putModel(modelRequest(key, { apiSupport: ModelApiSupport.UNSPECIFIED }))).created).toBe(true);
  });

  it('refuses a number that the enum does not have', async () => {
    const key = await addKey(clients, { provider: ModelProvider.OPENAI });
    await expect(failureOf(clients.models.putModel(modelRequest(key, { apiSupport: 99 })))).resolves.toMatchObject({ reason: 'model-field-invalid', metadata: { field: 'api_support' } });
  });

  it('reads UNSPECIFIED for an Anthropic model in every list', async () => {
    const key = await addKey(clients, { provider: ModelProvider.OPENAI });
    await addModel(clients, key, { apiSupport: ModelApiSupport.CHAT_COMPLETIONS });
    const change = (provider: ModelProvider) => clients.models.replaceModelCredentialSecret({ scopePrn: ORG, name: 'Primary', secret: { source: { case: 'value', value: SECRET } }, provider });
    const availableSupport = async () => (await clients.models.listAvailableModels({ scopePrn: ORG })).models.map((m) => m.apiSupport);

    // The stored value stays. An Anthropic key hides it.
    await change(ModelProvider.ANTHROPIC);
    expect(await listed()).toEqual([ModelApiSupport.UNSPECIFIED]);
    expect(await availableSupport()).toEqual([ModelApiSupport.UNSPECIFIED]);

    await change(ModelProvider.OPENAI);
    expect(await listed()).toEqual([ModelApiSupport.CHAT_COMPLETIONS]);
    expect(await availableSupport()).toEqual([ModelApiSupport.CHAT_COMPLETIONS]);
  });

  it('takes the value of a seed model', async () => {
    const keyId = '0190a1e7-0000-7000-8000-000000000001';
    clients = world({
      credentials: [{ id: keyId, scopePrn: ORG, name: 'Seeded', provider: ModelProvider.OPENAI }],
      models: [{ id: '0190a1e8-0000-7000-8000-000000000001', scopePrn: ORG, name: 'gpt', credentialId: keyId, vendorModel: 'gpt', apiSupport: ModelApiSupport.RESPONSES }],
    }).clients;
    expect(await listed()).toEqual([ModelApiSupport.RESPONSES]);
  });
});

// SMA-1155: the fake mirrors `paigasus-iam/src/application/models/models.rs` for ask_stream_usage.
describe('ask_stream_usage', () => {
  let clients: IamClients;
  beforeEach(() => {
    clients = world().clients;
  });

  const listed = async (): Promise<boolean[]> => (await clients.models.listModels({ scopePrn: ORG })).models.map((m) => m.askStreamUsage);

  it('stores false on a create with no field, keeps true on an update with no field, and clears it with false', async () => {
    const key = await addKey(clients, { provider: ModelProvider.OPENAI });
    await addModel(clients, key);
    expect(await listed()).toEqual([false]);
    await addModel(clients, key, { askStreamUsage: true });
    expect(await listed()).toEqual([true]);
    await addModel(clients, key, { vendorModel: 'other' });
    expect(await listed()).toEqual([true]);
    await addModel(clients, key, { askStreamUsage: false });
    expect(await listed()).toEqual([false]);
  });

  it('refuses true on an Anthropic key with model-field-invalid (ask_stream_usage) and accepts false', async () => {
    const key = await addKey(clients);
    await expect(failureOf(clients.models.putModel(modelRequest(key, { askStreamUsage: true })))).resolves.toMatchObject({
      code: Code.InvalidArgument,
      reason: 'model-field-invalid',
      metadata: { field: 'ask_stream_usage' },
    });
    expect(await listed()).toEqual([]);
    expect((await clients.models.putModel(modelRequest(key, { askStreamUsage: false }))).created).toBe(true);
  });

  it('reads false for a model of an Anthropic key, and the stored value again after a move back', async () => {
    const key = await addKey(clients, { provider: ModelProvider.OPENAI });
    await addModel(clients, key, { askStreamUsage: true });
    const change = (provider: ModelProvider) => clients.models.replaceModelCredentialSecret({ scopePrn: ORG, name: 'Primary', secret: { source: { case: 'value', value: SECRET } }, provider });

    await change(ModelProvider.ANTHROPIC);
    expect(await listed()).toEqual([false]);
    await change(ModelProvider.OPENAI);
    expect(await listed()).toEqual([true]);
  });

  it('takes the value of a seed model', async () => {
    const keyId = '0190a1e7-0000-7000-8000-000000000001';
    clients = world({
      credentials: [{ id: keyId, scopePrn: ORG, name: 'Seeded', provider: ModelProvider.OPENAI }],
      models: [{ id: '0190a1e8-0000-7000-8000-000000000001', scopePrn: ORG, name: 'gpt', credentialId: keyId, vendorModel: 'gpt', askStreamUsage: true }],
    }).clients;
    expect(await listed()).toEqual([true]);
  });
});

describe('grants', () => {
  it('lists the three subjects with the granted models', async () => {
    const { clients } = world();
    const key = await addKey(clients);
    const zeta = await addModel(clients, key, { name: 'zeta' });
    const alpha = await addModel(clients, key, { name: 'alpha', state: ModelState.DISABLED });
    expect((await clients.models.putModelGrant({ modelId: zeta, granteePrn: TEAM })).created).toBe(true);
    expect((await clients.models.putModelGrant({ modelId: zeta, granteePrn: TEAM })).created).toBe(false);
    await clients.models.putModelGrant({ modelId: alpha, granteePrn: PROJECT });
    await clients.models.putModelGrant({ modelId: zeta, granteePrn: PROJECT });

    const byModel = await clients.models.listModelGrants({ subject: { case: 'modelId', value: zeta } });
    expect(byModel.grants.map((g) => g.granteePrn)).toEqual([TEAM, PROJECT]);
    expect(byModel.models).toHaveLength(1);
    expect(byModel.models[0]).toMatchObject({ id: zeta, name: 'zeta', ownerScopePrn: ORG, provider: ModelProvider.ANTHROPIC, state: ModelState.ACTIVE, credentialState: ModelState.ACTIVE });

    const byGrantee = await clients.models.listModelGrants({ subject: { case: 'granteePrn', value: PROJECT } });
    expect(byGrantee.grants.map((g) => g.modelId)).toEqual([alpha, zeta]);
    expect(byGrantee.models.map((m) => m.name)).toEqual(['alpha', 'zeta']);

    const byOwner = await clients.models.listModelGrants({ subject: { case: 'ownerScopePrn', value: ORG } });
    expect(byOwner.grants).toHaveLength(3);
    expect(byOwner.models.map((m) => m.name)).toEqual(['alpha', 'zeta']);

    expect((await clients.models.deleteModelGrant({ modelId: zeta, granteePrn: TEAM })).deleted).toBe(true);
    expect((await clients.models.deleteModelGrant({ modelId: zeta, granteePrn: TEAM })).deleted).toBe(false);
    await expect(failureOf(clients.models.listModelGrants({}))).resolves.toMatchObject({ reason: 'missing-required-field', metadata: { field: 'subject' } });
    await expect(failureOf(clients.models.listModelGrants({ subject: { case: 'granteePrn', value: ORG } }))).resolves.toMatchObject({ reason: 'model-grant-invalid' });
  });

  it('holds the grantee rules', async () => {
    const { clients } = world();
    const orgModel = await addModel(clients, await addKey(clients));
    const teamModel = await addModel(clients, await addKey(clients, { scopePrn: TEAM }), { scopePrn: TEAM });
    const projectModel = await addModel(clients, await addKey(clients, { scopePrn: PROJECT }), { scopePrn: PROJECT });
    for (const [modelId, granteePrn] of [
      [orgModel, ORG],
      [orgModel, UNKNOWN_PROJECT],
      [orgModel, OTHER_TEAM],
      [teamModel, TEAM],
      [teamModel, PROJECT_2],
      [projectModel, PROJECT],
    ] as const) {
      await expect(failureOf(clients.models.putModelGrant({ modelId, granteePrn })), granteePrn).resolves.toMatchObject({ code: Code.InvalidArgument, reason: 'model-grant-invalid' });
    }
    expect((await clients.models.putModelGrant({ modelId: teamModel, granteePrn: PROJECT })).created).toBe(true);
    await expect(failureOf(clients.models.putModelGrant({ modelId: '0190a100-0000-7000-8000-0000000000aa', granteePrn: TEAM }))).resolves.toMatchObject({ code: Code.NotFound, reason: 'not-found' });
  });
});

describe('the available models', () => {
  it('follows the owner, the grants and the name precedence, and leaves out disabled records', async () => {
    const { clients } = world();
    const orgKey = await addKey(clients);
    const shared = await addModel(clients, orgKey, { name: 'shared' });
    const orgOnly = await addModel(clients, orgKey, { name: 'org-only' });
    await clients.models.putModelGrant({ modelId: shared, granteePrn: TEAM });
    await clients.models.putModelGrant({ modelId: orgOnly, granteePrn: TEAM });

    // The org sees its own models. A team sees only what it has a grant for, and its own.
    expect(await available(clients, ORG)).toEqual([`org-only@${ORG}`, `shared@${ORG}`]);
    expect(await available(clients, TEAM)).toEqual([`org-only@${ORG}`, `shared@${ORG}`]);
    // A grant to a team does not reach the projects of the team.
    expect(await available(clients, PROJECT)).toEqual([]);

    // The team model of the same name wins over the org model.
    const teamKey = await addKey(clients, { scopePrn: TEAM });
    const teamShared = await addModel(clients, teamKey, { scopePrn: TEAM, name: 'shared' });
    expect(await available(clients, TEAM)).toEqual([`org-only@${ORG}`, `shared@${TEAM}`]);

    // A project gets a team model by a grant only.
    expect(await available(clients, PROJECT)).toEqual([]);
    await clients.models.putModelGrant({ modelId: shared, granteePrn: PROJECT });
    await clients.models.putModelGrant({ modelId: teamShared, granteePrn: PROJECT });
    expect(await available(clients, PROJECT)).toEqual([`shared@${TEAM}`]);

    // A disabled model hides the lower levels of its name, and it is not in the list.
    await clients.models.putModel(modelRequest(teamKey, { scopePrn: TEAM, name: 'shared', state: ModelState.DISABLED }));
    expect(await available(clients, TEAM)).toEqual([`org-only@${ORG}`]);
    expect(await available(clients, PROJECT)).toEqual([]);

    // A disabled key removes its models.
    await clients.models.putModelCredential(keyRequest({ secret: undefined, state: ModelState.DISABLED }));
    expect(await available(clients, ORG)).toEqual([]);
  });

  it('refuses a call with no scope and a scope that has no models', async () => {
    const { clients } = world();
    await expect(failureOf(clients.models.listAvailableModels({}))).resolves.toMatchObject({ reason: 'missing-required-field', metadata: { field: 'scope_prn' } });
    await expect(failureOf(clients.models.listAvailableModels({ scopePrn: 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000' }))).resolves.toMatchObject({
      code: Code.PermissionDenied,
      reason: 'forbidden',
    });
  });
});

// IAM's policy forbid-archived-writes (libs/paigasus-iam-core/src/authz/roles.rs) refuses each
// write on a node whose effective status is archived. The effective status includes the ancestors.
describe('the writes on an archived scope', () => {
  const KEY_ID = '0190a1e7-0000-7000-8000-000000000001';
  const MODEL_ID = '0190a1e8-0000-7000-8000-000000000001';

  /** One key, one model and one grant at `scopePrn`. */
  const seedAt = (scopePrn: string, granteePrn: string): ModelWorldSeed => ({
    credentials: [{ id: KEY_ID, scopePrn, name: 'Seeded', provider: ModelProvider.ANTHROPIC }],
    models: [{ id: MODEL_ID, scopePrn, name: 'sonnet', credentialId: KEY_ID, vendorModel: 'claude-sonnet-5-5' }],
    grants: [{ modelId: MODEL_ID, granteePrn }],
  });

  async function expectEachWriteRefused(clients: IamClients, scopePrn: string, granteePrn: string): Promise<void> {
    const secret = { source: { case: 'value' as const, value: SECRET } };
    const writes: Record<string, () => Promise<unknown>> = {
      putModelCredential: () => clients.models.putModelCredential(keyRequest({ scopePrn, name: 'new' })),
      replaceModelCredentialSecret: () => clients.models.replaceModelCredentialSecret({ scopePrn, name: 'Seeded', secret }),
      deleteModelCredential: () => clients.models.deleteModelCredential({ scopePrn, name: 'none' }),
      putModel: () => clients.models.putModel(modelRequest(KEY_ID, { scopePrn })),
      deleteModel: () => clients.models.deleteModel({ scopePrn, name: 'sonnet' }),
      putModelGrant: () => clients.models.putModelGrant({ modelId: MODEL_ID, granteePrn }),
      deleteModelGrant: () => clients.models.deleteModelGrant({ modelId: MODEL_ID, granteePrn }),
    };
    for (const [name, write] of Object.entries(writes)) {
      await expect(failureOf(write()), name).resolves.toMatchObject({ code: Code.PermissionDenied, reason: 'forbidden' });
    }
    // The reads stay permitted, and nothing changed.
    expect((await clients.models.listModelCredentials({ scopePrn })).credentials.map((c) => [c.name, c.generation])).toEqual([['Seeded', 1n]]);
    expect((await clients.models.listModels({ scopePrn })).models).toHaveLength(1);
    expect((await clients.models.listModelGrants({ subject: { case: 'modelId', value: MODEL_ID } })).grants).toHaveLength(1);
  }

  it('refuses each write on an archived node', async () => {
    const { clients } = world({ ...seedAt(TEAM, PROJECT), nodes: { ...NODES, teams: [{ prn: TEAM, archived: true }] } });
    await expectEachWriteRefused(clients, TEAM, PROJECT);
  });

  it('refuses each write below an archived team', async () => {
    const nodes = { teams: [{ prn: TEAM, archived: true }], projects: [{ prn: PROJECT, teamPrn: TEAM }] };
    // A project model cannot be granted, so the seed has no grant and the grant calls are not here.
    const { clients } = world({ ...seedAt(PROJECT, PROJECT), grants: [], nodes });
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ scopePrn: PROJECT, name: 'new' })))).resolves.toMatchObject({ reason: 'forbidden' });
    await expect(failureOf(clients.models.deleteModel({ scopePrn: PROJECT, name: 'sonnet' }))).resolves.toMatchObject({ reason: 'forbidden' });
  });

  it('refuses a write below an archived organization', async () => {
    const { clients } = world({ nodes: { ...NODES, organizations: [{ prn: ORG, archived: true }] } });
    for (const scopePrn of [ORG, TEAM, PROJECT]) {
      await expect(failureOf(clients.models.putModelCredential(keyRequest({ scopePrn }))), scopePrn).resolves.toMatchObject({ reason: 'forbidden' });
    }
  });

  it('refuses before it checks the fields and the PRN', async () => {
    const { clients } = world({ nodes: { ...NODES, teams: [{ prn: TEAM, archived: true }] } });
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ scopePrn: TEAM, name: 'bad name' })))).resolves.toMatchObject({ reason: 'forbidden' });
    await expect(failureOf(clients.models.deleteModel({ scopePrn: TEAM.replace(ORG_ID, OTHER_ORG_ID), name: 'x' }))).resolves.toMatchObject({ reason: 'forbidden' });
  });

  it('can revoke a grant from an archived grantee', async () => {
    const nodes = { teams: [{ prn: TEAM }], projects: [{ prn: PROJECT, teamPrn: TEAM, archived: true }] };
    const { clients } = world({ ...seedAt(ORG, PROJECT), nodes });
    expect((await clients.models.deleteModelGrant({ modelId: MODEL_ID, granteePrn: PROJECT })).deleted).toBe(true);
    expect((await clients.models.putModelGrant({ modelId: MODEL_ID, granteePrn: PROJECT })).created).toBe(true);
  });
});

describe('the seed and the handlers', () => {
  const KEY_ID = '0190a1e7-0000-7000-8000-000000000001';
  const MODEL_ID = '0190a1e8-0000-7000-8000-000000000001';
  const SEED: ModelWorldSeed = {
    credentials: [{ id: KEY_ID, scopePrn: ORG, name: 'Seeded', provider: ModelProvider.ANTHROPIC, secret: SECRET }],
    models: [{ id: MODEL_ID, scopePrn: ORG, name: 'sonnet', credentialId: KEY_ID, vendorModel: 'claude-sonnet-5-5' }],
    grants: [{ modelId: MODEL_ID, granteePrn: PROJECT }],
  };

  it('reads the seed with its ids', async () => {
    const { clients, handlers } = world(SEED);
    expect((await clients.models.listModelCredentials({ scopePrn: ORG })).credentials.map((c) => c.id)).toEqual([KEY_ID]);
    expect((await clients.models.listModels({ scopePrn: ORG })).models.map((m) => m.id)).toEqual([MODEL_ID]);
    expect(await available(clients, PROJECT)).toEqual([`sonnet@${ORG}`]);
    expect(handlers.secrets.get(KEY_ID)).toBe(SECRET);
  });

  it('refuses a seed that IAM cannot hold', () => {
    const models = SEED.models!.map((model) => ({ ...model, vendorModel: '' }));
    expect(() => modelWorldHandlers({ ...SEED, models })).toThrow(ConnectError);
  });

  it('names the model and the key of a model whose key is not in the seed', () => {
    const id = '0190a1f0-0000-7000-8000-00000000dead';
    const seed: ModelWorldSeed = { models: [{ id: '0190a1f0-0000-7000-8000-00000000beef', scopePrn: ORG, name: 'orphan', credentialId: id, vendorModel: 'v' }] };
    expect(() => modelWorldHandlers({ nodes: NODES, ...seed })).toThrow(`model world seed: the model orphan names the key ${id}, which is not in the seed`);
  });

  it('accepts an upper-case reference to a seed key', async () => {
    const seed: ModelWorldSeed = {
      credentials: [{ id: KEY_ID, scopePrn: ORG, name: 'main', provider: ModelProvider.ANTHROPIC }],
      models: [{ id: MODEL_ID, scopePrn: ORG, name: 'sonnet', credentialId: KEY_ID.toUpperCase(), vendorModel: 'claude-sonnet-5-5' }],
    };
    const { clients } = world(seed);
    expect((await clients.models.listModels({ scopePrn: ORG })).models.map((m) => m.credentialId)).toEqual([KEY_ID]);
  });

  it('refuses a seed with a duplicate or a non-canonical id, and a seed that replaces a record', () => {
    const [key] = SEED.credentials!;
    const [model] = SEED.models!;
    const [grant] = SEED.grants!;
    const otherId = '0190a1e8-0000-7000-8000-000000000002';
    const bad: Record<string, ModelWorldSeed> = {
      'two keys with one id': { credentials: [key!, { ...key!, name: 'other' }] },
      'two models with one id': { ...SEED, models: [model!, { ...model!, name: 'other' }] },
      'an upper-case key id': { credentials: [{ ...key!, id: KEY_ID.toUpperCase() }] },
      'a model id that is no uuid': { ...SEED, models: [{ ...model!, id: 'sonnet' }], grants: [] },
      'two models with one name': { ...SEED, models: [model!, { ...model!, id: otherId }] },
      'two equal grants': { ...SEED, grants: [grant!, grant!] },
    };
    for (const [name, seed] of Object.entries(bad)) {
      expect(() => modelWorldHandlers({ nodes: NODES, ...seed }), name).toThrow(/seed/);
    }
  });

  it('leaves out the records of an archived node', async () => {
    const { clients } = world({ ...SEED, nodes: { ...NODES, projects: [{ prn: PROJECT, teamPrn: TEAM, archived: true }] } });
    expect(await available(clients, PROJECT)).toEqual([]);
  });

  it('leaves out the models of an archived parent', async () => {
    for (const nodes of [
      { ...NODES, teams: [{ prn: TEAM, archived: true }] },
      { ...NODES, organizations: [{ prn: ORG, archived: true }] },
    ]) {
      const seed: ModelWorldSeed = {
        credentials: [{ id: KEY_ID, scopePrn: PROJECT, name: 'Seeded', provider: ModelProvider.ANTHROPIC }],
        models: [{ id: MODEL_ID, scopePrn: PROJECT, name: 'own', credentialId: KEY_ID, vendorModel: 'claude-sonnet-5-5' }],
      };
      const { clients } = world({ ...seed, nodes });
      expect(await available(clients, PROJECT)).toEqual([]);
    }
  });

  it('holds the limits', async () => {
    const { clients } = world({ limits: { credentials: 1, models: 1, grants: 1 } });
    const key = await addKey(clients);
    await expect(failureOf(clients.models.putModelCredential(keyRequest({ name: 'second' })))).resolves.toMatchObject({ reason: 'model-credential-limit-exceeded' });
    const model = await addModel(clients, key);
    await expect(failureOf(clients.models.putModel(modelRequest(key, { name: 'second' })))).resolves.toMatchObject({ reason: 'model-limit-exceeded' });
    await clients.models.putModelGrant({ modelId: model, granteePrn: TEAM });
    await expect(failureOf(clients.models.putModelGrant({ modelId: model, granteePrn: TEAM_2 }))).resolves.toMatchObject({ reason: 'model-grant-limit-exceeded' });
  });

  it('lets a test deny one method', async () => {
    const { clients, handlers } = world(SEED);
    iam.setHandlers({
      ...handlers,
      'models.deleteModel': () => {
        throw denial();
      },
    });
    await expect(failureOf(clients.models.deleteModel({ scopePrn: ORG, name: 'sonnet' }))).resolves.toMatchObject({ reason: 'forbidden' });
    expect((await clients.models.listModels({ scopePrn: ORG })).models).toHaveLength(1);
  });
});
