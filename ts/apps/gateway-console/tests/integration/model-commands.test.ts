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
import { ModelApiSupport, ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { addModel, addModelForm, deleteModel, deleteModelForm, editModel, editModelForm, modelFormFailure, modelStateForm, setModelState } from '../../app/(console)/models/model-commands';
import { IDS, callsSince, clientsFor } from './support';

const ORG = organizationPrn(IDS.orgA);
const id = (n: number): string => `0190a1f0-0000-7000-8000-${String(n).padStart(12, '0')}`;
const KEY = id(1);
const KEY_2 = id(2);
const MODEL = id(11);
const ODD_MODEL = id(12);
/** The id that an old page holds after another admin deleted the model and added the name again. */
const OLD_ID = id(99);
/** A name with each character that a URL would break. */
const ODD_NAME = 'org/model:v1@beta';
const ALL_PRICES = { input: '3.5', output: '15', cacheRead: '0', cacheWrite: '0.075' };

const SEED: ModelWorldSeed = {
  credentials: [
    { id: KEY, scopePrn: ORG, name: 'anthropic-main', provider: ModelProvider.ANTHROPIC },
    { id: KEY_2, scopePrn: ORG, name: 'second', provider: ModelProvider.ANTHROPIC },
  ],
  models: [
    { id: MODEL, scopePrn: ORG, name: 'claude-main', credentialId: KEY, vendorModel: 'vendor-a', maxOutputTokens: 100, contextWindowTokens: 200, prices: ALL_PRICES },
    { id: ODD_MODEL, scopePrn: ORG, name: ODD_NAME, credentialId: KEY_2, vendorModel: 'vendor-b', state: ModelState.DISABLED, maxOutputTokens: 10, contextWindowTokens: 20, prices: { output: '0' } },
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

const FIELDS: Record<'scopePrn' | 'name' | 'credentialId' | 'vendorModel' | 'maxOutputTokens' | 'contextWindowTokens' | 'priceInput' | 'priceOutput' | 'priceCacheRead' | 'priceCacheWrite', string> & {
  apiSupport?: string;
  askStreamUsage?: string;
} = {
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
const editInput = (over: Partial<typeof FIELDS & { modelId: string }> = {}) => editModelForm.parse({ ...FIELDS, name: 'claude-main', modelId: over.name === ODD_NAME ? ODD_MODEL : MODEL, ...over });
const stateInput = (name: string, modelId: string, state = 'disabled') => modelStateForm.parse({ scopePrn: ORG, name, modelId, state });
const deleteInput = (name: string, modelId: string) => deleteModelForm.parse({ scopePrn: ORG, name, modelId });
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
    expect(modelStateForm.safeParse({ scopePrn: ORG, name: 'a', modelId: MODEL, state: 'gone' }).success).toBe(false);
    expect(deleteModelForm.safeParse({ scopePrn: ORG, name: '', modelId: MODEL }).success).toBe(false);
  });

  it('needs the id of the model for edit, state and delete, and not for add', () => {
    expect(addModelForm.parse({ ...FIELDS, modelId: MODEL })).not.toHaveProperty('modelId');
    expect(editModelForm.safeParse(FIELDS).success).toBe(false);
    expect(modelStateForm.safeParse({ scopePrn: ORG, name: 'a', state: 'active' }).success).toBe(false);
    expect(deleteModelForm.safeParse({ scopePrn: ORG, name: 'a' }).success).toBe(false);
  });

  it.each([
    ['name', 'x'.repeat(257), ErrorReason.MODEL_NAME_INVALID, 'name'],
    ['credentialId', 'x'.repeat(129), ErrorReason.MODEL_FIELD_INVALID, 'credential_id'],
    ['vendorModel', 'x'.repeat(1025), ErrorReason.MODEL_FIELD_INVALID, 'vendor_model'],
    ['priceInput', '1'.repeat(65), ErrorReason.MODEL_FIELD_INVALID, 'prices.input'],
    ['priceOutput', '1'.repeat(65), ErrorReason.MODEL_FIELD_INVALID, 'prices.output'],
    ['priceCacheRead', '1'.repeat(65), ErrorReason.MODEL_FIELD_INVALID, 'prices.cache_read'],
    ['priceCacheWrite', '1'.repeat(65), ErrorReason.MODEL_FIELD_INVALID, 'prices.cache_write'],
  ])('refuses a %s over its bound at its field', (name, value, reason, field) => {
    const parsed = addModelForm.safeParse({ ...FIELDS, [name]: value });
    expect(parsed.success).toBe(false);
    if (!parsed.success) expect(modelFormFailure(parsed.error)).toMatchObject({ ok: false, error: { reason, metadata: { field } } });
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

  it('gives not-found for the same name with a different id, with no write', async () => {
    const calls = callsSince(iam);
    const result = await editModel(deps(), editInput({ modelId: OLD_ID }));
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND } });
    expect(await stored('claude-main')).toMatchObject({ vendorModel: 'vendor-a' });
  });
});

describe('apiSupport', () => {
  const OPENAI_KEY = id(3);
  const OPENAI_MODEL = id(13);
  const ANTHROPIC_KEY = id(4);

  beforeEach(() => {
    iam.setHandlers(
      modelWorldHandlers({
        credentials: [
          { id: OPENAI_KEY, scopePrn: ORG, name: 'openai-main', provider: ModelProvider.OPENAI },
          { id: ANTHROPIC_KEY, scopePrn: ORG, name: 'anthropic-main', provider: ModelProvider.ANTHROPIC },
        ],
        models: [
          {
            id: OPENAI_MODEL,
            scopePrn: ORG,
            name: 'gpt-main',
            credentialId: OPENAI_KEY,
            vendorModel: 'vendor-o',
            apiSupport: ModelApiSupport.RESPONSES,
            maxOutputTokens: 100,
            contextWindowTokens: 200,
          },
        ],
      }),
    );
  });

  it.each([
    ['chat_completions', ModelApiSupport.CHAT_COMPLETIONS],
    ['responses', ModelApiSupport.RESPONSES],
    ['both', ModelApiSupport.BOTH],
  ])('maps apiSupport %s to the proto enum', async (value, wire) => {
    const calls = callsSince(iam);
    expect(await addModel(deps(), addInput({ credentialId: OPENAI_KEY, apiSupport: value }))).toEqual({ ok: true, replacedExisting: false });
    expect(calls('models.putModel')[0]?.request).toMatchObject({ apiSupport: wire });
    expect(await stored('new-model')).toMatchObject({ apiSupport: wire });
  });

  it.each([
    ['no field', undefined],
    ['the null of an absent form field', null],
  ])('omits apiSupport when the form has none (%s)', async (_label, value) => {
    const calls = callsSince(iam);
    const input = editModelForm.parse({ ...FIELDS, name: 'gpt-main', modelId: OPENAI_MODEL, credentialId: OPENAI_KEY, apiSupport: value });
    expect(await editModel(deps(), input)).toMatchObject({ ok: true });
    expect((calls('models.putModel')[0]?.request as { apiSupport?: unknown }).apiSupport).toBeUndefined();
    expect(await stored('gpt-main')).toMatchObject({ apiSupport: ModelApiSupport.RESPONSES });
  });

  it('clears the stored value when an edit moves the model to an Anthropic key', async () => {
    const calls = callsSince(iam);
    const edit = (credentialId: string, apiSupport: string | undefined) => editModel(deps(), editModelForm.parse({ ...FIELDS, name: 'gpt-main', modelId: OPENAI_MODEL, credentialId, apiSupport }));
    expect(await edit(ANTHROPIC_KEY, 'unspecified')).toMatchObject({ ok: true });
    expect(calls('models.putModel')[0]?.request).toMatchObject({ apiSupport: ModelApiSupport.UNSPECIFIED });
    // IAM reads UNSPECIFIED for each Anthropic model. A move back to the OpenAI key shows the stored value.
    expect(await edit(OPENAI_KEY, undefined)).toMatchObject({ ok: true });
    expect(await stored('gpt-main')).toMatchObject({ apiSupport: ModelApiSupport.BOTH });
  });

  it('refuses a value that is not in the list, at its field', () => {
    const parsed = addModelForm.safeParse({ ...FIELDS, apiSupport: 'all' });
    expect(parsed.success).toBe(false);
    if (!parsed.success) expect(modelFormFailure(parsed.error)).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: 'api_support' } } });
  });

  it('setModelState sends no apiSupport', async () => {
    const calls = callsSince(iam);
    expect(await setModelState(deps(), stateInput('gpt-main', OPENAI_MODEL))).toEqual({ ok: true });
    expect((calls('models.putModel')[0]?.request as { apiSupport?: unknown }).apiSupport).toBeUndefined();
    expect(await stored('gpt-main')).toMatchObject({ apiSupport: ModelApiSupport.RESPONSES });
  });
});

describe('askStreamUsage', () => {
  const OPENAI_KEY = id(3);
  const OPENAI_MODEL = id(13);
  const asks = async (name: string): Promise<boolean> => (await stored(name))!.askStreamUsage;
  const sent = (request: unknown): unknown => (request as { askStreamUsage?: unknown }).askStreamUsage;

  beforeEach(() => {
    iam.setHandlers(
      modelWorldHandlers({
        credentials: [{ id: OPENAI_KEY, scopePrn: ORG, name: 'openai-main', provider: ModelProvider.OPENAI }],
        models: [{ id: OPENAI_MODEL, scopePrn: ORG, name: 'gpt-main', credentialId: OPENAI_KEY, vendorModel: 'vendor-o', askStreamUsage: true, maxOutputTokens: 100, contextWindowTokens: 200 }],
      }),
    );
  });

  const edit = (value: unknown) => editModelForm.parse({ ...FIELDS, name: 'gpt-main', modelId: OPENAI_MODEL, credentialId: OPENAI_KEY, askStreamUsage: value });

  it.each([
    ['true', true],
    ['false', false],
  ])('sends askStreamUsage %s', async (value, wire) => {
    const calls = callsSince(iam);
    expect(await addModel(deps(), addInput({ credentialId: OPENAI_KEY, askStreamUsage: value }))).toEqual({ ok: true, replacedExisting: false });
    expect(sent(calls('models.putModel')[0]?.request)).toBe(wire);
    expect(await asks('new-model')).toBe(wire);
  });

  it.each([
    ['no field', undefined],
    ['the null of an absent form field', null],
  ])('omits askStreamUsage when the form has none (%s)', async (_label, value) => {
    const calls = callsSince(iam);
    expect(await editModel(deps(), edit(value))).toMatchObject({ ok: true });
    expect(sent(calls('models.putModel')[0]?.request)).toBeUndefined();
    expect(await asks('gpt-main')).toBe(true);
  });

  it('turns the setting off with false', async () => {
    expect(await editModel(deps(), edit('false'))).toMatchObject({ ok: true });
    expect(await asks('gpt-main')).toBe(false);
  });

  it('refuses a value that is not in the list, at its field', () => {
    const parsed = addModelForm.safeParse({ ...FIELDS, askStreamUsage: 'on' });
    expect(parsed.success).toBe(false);
    if (!parsed.success) expect(modelFormFailure(parsed.error)).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: 'ask_stream_usage' } } });
  });

  it('setModelState sends no askStreamUsage', async () => {
    const calls = callsSince(iam);
    expect(await setModelState(deps(), stateInput('gpt-main', OPENAI_MODEL))).toEqual({ ok: true });
    expect(sent(calls('models.putModel')[0]?.request)).toBeUndefined();
    expect(await asks('gpt-main')).toBe(true);
  });
});

describe('setModelState', () => {
  it.each([
    ['claude-main', MODEL, 'disabled', ModelState.DISABLED, KEY, 'vendor-a', 100, 200, ALL_PRICES],
    [ODD_NAME, ODD_MODEL, 'active', ModelState.ACTIVE, KEY_2, 'vendor-b', 10, 20, { output: '0' }],
  ] as const)('sends all fields and prices of the stored model (%s)', async (name, modelId, state, wire, credentialId, vendorModel, maxOutputTokens, contextWindowTokens, stated) => {
    const calls = callsSince(iam);
    expect(await setModelState(deps(), stateInput(name, modelId, state))).toEqual({ ok: true });
    const put = calls('models.putModel')[0]?.request;
    expect(put).toMatchObject({ name, credentialId, vendorModel, maxOutputTokens, contextWindowTokens, state: wire });
    expect(prices(put)).toEqual(stated);
    expect(prices(await stored(name))).toEqual(stated);
  });

  it('gives not-found for a model that is gone, with no write', async () => {
    const calls = callsSince(iam);
    const result = await setModelState(deps(), stateInput('gone', MODEL));
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND } });
  });

  it('gives not-found for the same name with a different id, with no write', async () => {
    const calls = callsSince(iam);
    const result = await setModelState(deps(), stateInput('claude-main', OLD_ID));
    expect(calls('models.putModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND } });
    expect(await stored('claude-main')).toMatchObject({ state: ModelState.ACTIVE });
  });
});

describe('deleteModel', () => {
  it.each([
    ['claude-main', MODEL],
    [ODD_NAME, ODD_MODEL],
  ])('deletes %s', async (name, modelId) => {
    expect(await deleteModel(deps(), deleteInput(name, modelId))).toEqual({ ok: true });
    expect(await stored(name)).toBeUndefined();
  });

  it('is a success with no write for a model that is already gone', async () => {
    const calls = callsSince(iam);
    expect(await deleteModel(deps(), deleteInput('gone', OLD_ID))).toEqual({ ok: true });
    expect(calls('models.deleteModel')).toHaveLength(0);
  });

  it.each([
    ['the name belongs to a different id', 'claude-main', OLD_ID],
    ['the id has a different name', 'gone', MODEL],
    ['the name and the id belong to two models', 'claude-main', ODD_MODEL],
  ])('gives not-found with no write when %s', async (_label, name, modelId) => {
    const calls = callsSince(iam);
    const result = await deleteModel(deps(), deleteInput(name, modelId));
    expect(calls('models.deleteModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.NOT_FOUND } });
    expect(await stored('claude-main')).toBeDefined();
  });

  it('writes nothing when the list fails', async () => {
    script({
      'models.listModels': () => {
        throw denial();
      },
    });
    const calls = callsSince(iam);
    const result = await deleteModel(deps(), deleteInput('claude-main', MODEL));
    expect(calls('models.deleteModel')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(result).not.toHaveProperty('unknownResult', true);
  });

  it('says that the result is unknown after a lost answer', async () => {
    script({
      'models.deleteModel': () => {
        throw new ConnectError('lost', Code.Unavailable);
      },
    });
    expect(await deleteModel(deps(), deleteInput('claude-main', MODEL))).toMatchObject({ ok: false, unknownResult: true });
  });
});
