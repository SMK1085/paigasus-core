// SPDX-License-Identifier: Apache-2.0
//
// The four commands of the models (SMA-1019 spec § 5.3) and their actions against the fake IAM with
// the stateful ModelService, which has the rules of the real IAM. A command takes no mayI: IAM decides.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { organizationPrn } from '@paigasus/console-core';
import { denial, iamError, modelWorldHandlers, startFakeIam, type FakeIam, type FakeIamHandlers, type ModelWorldSeed } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { addModel, addModelForm, deleteModel, deleteModelForm, editModel, editModelForm, modelFormFailure, modelStateForm, setModelState } from '../../app/(console)/models/model-commands';
import { IDS, callsSince, clientsFor } from './support';

const ORG = organizationPrn(IDS.orgA);
const id = (n: number): string => `0190a1f0-0000-7000-8000-${String(n).padStart(12, '0')}`;
const KEY = id(1);
const KEY_2 = id(2);
/** A name with each character that a URL would break. */
const ODD_NAME = 'org/model:v1@beta';
const ALL_PRICES = { input: '3.5', output: '15', cacheRead: '0', cacheWrite: '0.075' };

const SEED: ModelWorldSeed = {
  credentials: [
    { id: KEY, scopePrn: ORG, name: 'anthropic-main', provider: ModelProvider.ANTHROPIC },
    { id: KEY_2, scopePrn: ORG, name: 'second', provider: ModelProvider.ANTHROPIC },
  ],
  models: [
    { id: id(11), scopePrn: ORG, name: 'claude-main', credentialId: KEY, vendorModel: 'vendor-a', maxOutputTokens: 100, contextWindowTokens: 200, prices: ALL_PRICES },
    { id: id(12), scopePrn: ORG, name: ODD_NAME, credentialId: KEY_2, vendorModel: 'vendor-b', state: ModelState.DISABLED, maxOutputTokens: 10, contextWindowTokens: 20, prices: { output: '0' } },
  ],
};

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

beforeEach(() => {
  script();
});

/** A new world, with `overrides` in place of some methods. */
function script(overrides: FakeIamHandlers = {}): void {
  iam.setHandlers({ ...modelWorldHandlers(SEED), ...overrides });
}

const deps = () => ({ models: clientsFor(iam).models });

async function stored(name: string) {
  const answer = await clientsFor(iam).models.listModels({ scopePrn: ORG });
  return answer.models.find((model) => model.name === name);
}

const FIELDS = {
  scopePrn: ORG,
  name: 'new-model',
  credentialId: KEY,
  vendorModel: 'vendor-c',
  maxOutputTokens: '64000',
  contextWindowTokens: '200000',
  priceInput: '',
  priceOutput: '',
  priceCacheRead: '',
  priceCacheWrite: '',
};
const addInput = (over: Partial<typeof FIELDS> = {}) => addModelForm.parse({ ...FIELDS, ...over });
const editInput = (over: Partial<typeof FIELDS> = {}) => editModelForm.parse({ ...FIELDS, name: 'claude-main', ...over });
/** The prices of a record or a request, without the type name of the message. */
const prices = (model: unknown): object => Object.fromEntries(Object.entries((model as { prices?: object } | undefined)?.prices ?? {}).filter(([name]) => name !== '$typeName'));

describe('the form schemas', () => {
  it.each(['64,000', '64.000', '64 000', '-1', '1e3', '', '0.5', '9999999999'])('refuses the token limit "%s" at its field', (value) => {
    for (const [field, at] of [
      ['maxOutputTokens', 'max_output_tokens'],
      ['contextWindowTokens', 'context_window_tokens'],
    ] as const) {
      const parsed = addModelForm.safeParse({ ...FIELDS, [field]: value });
      expect(parsed.success).toBe(false);
      if (!parsed.success) expect(modelFormFailure(parsed.error)).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: at } } });
    }
  });

  it('keeps a price as its text', () => {
    expect(addInput({ priceInput: ' 3.50 ', priceOutput: '0', priceCacheRead: '999999999.000001' })).toMatchObject({
      priceInput: '3.50',
      priceOutput: '0',
      priceCacheRead: '999999999.000001',
      priceCacheWrite: '',
    });
  });

  it('refuses an empty name, key or vendor model, and an unknown state', () => {
    for (const field of ['name', 'credentialId', 'vendorModel'] as const) expect(addModelForm.safeParse({ ...FIELDS, [field]: ' ' }).success).toBe(false);
    expect(modelStateForm.safeParse({ scopePrn: ORG, name: 'a', state: 'gone' }).success).toBe(false);
    expect(deleteModelForm.safeParse({ scopePrn: ORG, name: '' }).success).toBe(false);
  });
});

describe('addModel', () => {
  it('stores one active model, with no price for an empty field', async () => {
    const calls = callsSince(iam);
    expect(await addModel(deps(), addInput({ priceOutput: '0' }))).toEqual({ ok: true, replacedExisting: false });
    const put = calls('models.putModel');
    expect(put).toHaveLength(1);
    expect(put[0]?.request).toMatchObject({ name: 'new-model', credentialId: KEY, vendorModel: 'vendor-c', state: ModelState.ACTIVE, maxOutputTokens: 64000, contextWindowTokens: 200000 });
    // Absent, never 0: the request holds the one price that the person gave.
    expect(prices(put[0]?.request)).toEqual({ output: '0' });
    expect(prices(await stored('new-model'))).toEqual({ output: '0' });
  });

  it('refuses a name that exists, with no write', async () => {
    const calls = callsSince(iam);
    const result = await addModel(deps(), addInput({ name: 'claude-main' }));
    expect(calls('models.listModels')).toHaveLength(1);
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_DUPLICATE_NAME, metadata: { field: 'name' } } });
  });

  it('compares the name with case', async () => {
    expect(await addModel(deps(), addInput({ name: 'Claude-Main' }))).toEqual({ ok: true, replacedExisting: false });
  });

  it('takes a name with "/", ":" and "@"', async () => {
    expect(await addModel(deps(), addInput({ name: 'other/model:v2@x' }))).toEqual({ ok: true, replacedExisting: false });
    expect(await stored('other/model:v2@x')).toBeDefined();
  });

  it('says that it replaced a model when a second admin added the name after the read', async () => {
    script({ 'models.listModels': () => ({ models: [] }) });
    expect(await addModel(deps(), addInput({ name: 'claude-main' }))).toEqual({ ok: true, replacedExisting: true });
  });

  it('writes nothing when the list fails', async () => {
    script({
      'models.listModels': () => {
        throw denial();
      },
    });
    const calls = callsSince(iam);
    const result = await addModel(deps(), addInput());
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(result).not.toHaveProperty('unknownResult', true);
  });

  it.each([
    ['a name that IAM refuses', { name: 'no spaces' }, ErrorReason.MODEL_NAME_INVALID, 'name'],
    ['max output over the limit', { maxOutputTokens: '128001' }, ErrorReason.MODEL_FIELD_INVALID, 'max_output_tokens'],
    ['a context window too small', { contextWindowTokens: '64001' }, ErrorReason.MODEL_FIELD_INVALID, 'context_window_tokens'],
    ['a price with a sign', { priceCacheWrite: '-1' }, ErrorReason.MODEL_FIELD_INVALID, 'prices.cache_write'],
  ])('returns the error of IAM for %s', async (_label, over, reason, field) => {
    const result = await addModel(deps(), addInput(over));
    expect(result).toMatchObject({ ok: false, error: { reason, metadata: { field }, message: 'The request failed.' } });
    expect(result).not.toHaveProperty('unknownResult', true);
  });

  it.each([
    ['a lost answer', () => new ConnectError('LEAKMARK', Code.Unavailable)],
    ['internal', () => iamError(Code.Internal, 'internal', 'LEAKMARK')],
  ])('says that the result of the write is unknown after %s', async (_label, error) => {
    script({
      'models.putModel': () => {
        throw error();
      },
    });
    const result = await addModel(deps(), addInput());
    expect(result).toMatchObject({ ok: false, unknownResult: true });
    expect(JSON.stringify(result)).not.toContain('LEAKMARK');
  });
});

describe('editModel', () => {
  it('sends each field and each price of the form, and clears an emptied price', async () => {
    expect(await editModel(deps(), editInput({ credentialId: KEY_2, vendorModel: 'vendor-z', maxOutputTokens: '50', contextWindowTokens: '60', priceInput: '4' }))).toEqual({
      ok: true,
      replacedExisting: false,
    });
    const model = await stored('claude-main');
    expect(model).toMatchObject({ credentialId: KEY_2, vendorModel: 'vendor-z', maxOutputTokens: 50, contextWindowTokens: 60, state: ModelState.ACTIVE });
    expect(prices(model)).toEqual({ input: '4' });
  });

  it('keeps a disabled model disabled', async () => {
    expect(await editModel(deps(), editInput({ name: ODD_NAME, credentialId: KEY_2 }))).toMatchObject({ ok: true });
    expect(await stored(ODD_NAME)).toMatchObject({ state: ModelState.DISABLED, vendorModel: 'vendor-c' });
  });

  it('gives not-found for a name that is gone, with no write', async () => {
    const calls = callsSince(iam);
    const result = await editModel(deps(), editInput({ name: 'Claude-main' }));
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND, presentation: 'not-found' } });
    expect(result).not.toHaveProperty('unknownResult', true);
  });
});

describe('setModelState', () => {
  it.each([
    ['claude-main', 'disabled', ModelState.DISABLED, KEY, 'vendor-a', 100, 200, ALL_PRICES],
    [ODD_NAME, 'active', ModelState.ACTIVE, KEY_2, 'vendor-b', 10, 20, { output: '0' }],
  ] as const)('sends all fields and prices of the stored model (%s)', async (name, state, wire, credentialId, vendorModel, maxOutputTokens, contextWindowTokens, stated) => {
    const calls = callsSince(iam);
    expect(await setModelState(deps(), modelStateForm.parse({ scopePrn: ORG, name, state }))).toEqual({ ok: true });
    const put = calls('models.putModel')[0]?.request;
    expect(put).toMatchObject({ name, credentialId, vendorModel, maxOutputTokens, contextWindowTokens, state: wire });
    expect(prices(put)).toEqual(stated);
    expect(prices(await stored(name))).toEqual(stated);
  });

  it('gives not-found for a model that is gone, with no write', async () => {
    const calls = callsSince(iam);
    const result = await setModelState(deps(), modelStateForm.parse({ scopePrn: ORG, name: 'gone', state: 'disabled' }));
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND } });
  });
});

describe('deleteModel', () => {
  it.each(['claude-main', ODD_NAME])('deletes %s', async (name) => {
    expect(await deleteModel(deps(), deleteModelForm.parse({ scopePrn: ORG, name }))).toEqual({ ok: true });
    expect(await stored(name)).toBeUndefined();
  });

  it('is a success for a model that is already gone', async () => {
    expect(await deleteModel(deps(), deleteModelForm.parse({ scopePrn: ORG, name: 'gone' }))).toEqual({ ok: true });
  });

  it('says that the result is unknown after a lost answer', async () => {
    script({
      'models.deleteModel': () => {
        throw new ConnectError('lost', Code.Unavailable);
      },
    });
    expect(await deleteModel(deps(), deleteModelForm.parse({ scopePrn: ORG, name: 'claude-main' }))).toMatchObject({ ok: false, unknownResult: true });
  });
});
