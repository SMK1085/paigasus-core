// SPDX-License-Identifier: Apache-2.0
//
// The model actions (SMA-1019 spec § 5.3): the session, the form check, and the refresh of the
// settings pages. The rules of the commands are in model-commands.test.ts.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { organizationPrn } from '@paigasus/console-core';
import { modelWorldHandlers } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { ModelApiSupport, ModelProvider } from '@paigasus/sdk/iam/types';
import { addModelAction, deleteModelAction, editModelAction, setModelStateAction } from '../../app/(console)/models/actions';
import { revalidatedPaths } from '../support/next-cache';
import { IDS, clientsFor, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const ORG = organizationPrn(IDS.orgA);
const KEY = '0190a1f0-0000-7000-8000-000000000001';
let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

beforeEach(() => {
  env.iam.setHandlers(modelWorldHandlers({ credentials: [{ id: KEY, scopePrn: ORG, name: 'main', provider: ModelProvider.ANTHROPIC }] }));
});

function form(values: Record<string, string>): FormData {
  const data = new FormData();
  for (const [name, value] of Object.entries(values)) data.set(name, value);
  return data;
}

const MODEL = {
  scopePrn: ORG,
  name: 'org/model:v1@beta',
  credentialId: KEY,
  vendorModel: 'vendor-a',
  maxOutputTokens: '100',
  contextWindowTokens: '200',
  priceInput: '3.50',
  priceOutput: '',
  priceCacheRead: '',
  priceCacheWrite: '',
};
const PAGES = { path: '/orgs', type: 'layout' };

describe('the model actions', () => {
  it('add, edit, disable and delete a model, and refresh the settings pages after each', async () => {
    await installSession();
    expect(await addModelAction(null, form(MODEL))).toEqual({ ok: true, replacedExisting: false });
    const modelId = (await clientsFor(env.iam).models.listModels({ scopePrn: ORG })).models[0]!.id;
    expect(await editModelAction(null, form({ ...MODEL, modelId, vendorModel: 'vendor-b' }))).toEqual({ ok: true, replacedExisting: false });
    expect(await setModelStateAction(null, form({ scopePrn: ORG, name: MODEL.name, modelId, state: 'disabled' }))).toEqual({ ok: true });
    expect(await deleteModelAction(null, form({ scopePrn: ORG, name: MODEL.name, modelId }))).toEqual({ ok: true });
    expect(revalidatedPaths).toEqual([PAGES, PAGES, PAGES, PAGES]);
  });

  it.each([
    ['add', addModelAction],
    ['edit', editModelAction],
  ])('%s refuses a token limit with a comma at its field, with no refresh', async (_label, action) => {
    await installSession();
    const result = await action(null, form({ ...MODEL, modelId: KEY, maxOutputTokens: '64,000' }));
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: 'max_output_tokens' } } });
    expect(revalidatedPaths).toEqual([]);
  });

  it('passes apiSupport through the action', async () => {
    env.iam.setHandlers(modelWorldHandlers({ credentials: [{ id: KEY, scopePrn: ORG, name: 'main', provider: ModelProvider.OPENAI }] }));
    await installSession();
    const stored = async () => (await clientsFor(env.iam).models.listModels({ scopePrn: ORG })).models[0]!;
    expect(await addModelAction(null, form({ ...MODEL, apiSupport: 'chat_completions' }))).toEqual({ ok: true, replacedExisting: false });
    expect((await stored()).apiSupport).toBe(ModelApiSupport.CHAT_COMPLETIONS);
    expect(await editModelAction(null, form({ ...MODEL, modelId: (await stored()).id, apiSupport: 'responses' }))).toEqual({ ok: true, replacedExisting: false });
    expect((await stored()).apiSupport).toBe(ModelApiSupport.RESPONSES);
  });

  it('passes askStreamUsage through the action', async () => {
    env.iam.setHandlers(modelWorldHandlers({ credentials: [{ id: KEY, scopePrn: ORG, name: 'main', provider: ModelProvider.OPENAI }] }));
    await installSession();
    const stored = async () => (await clientsFor(env.iam).models.listModels({ scopePrn: ORG })).models[0]!;
    expect(await addModelAction(null, form({ ...MODEL, askStreamUsage: 'true' }))).toEqual({ ok: true, replacedExisting: false });
    expect((await stored()).askStreamUsage).toBe(true);
    expect(await editModelAction(null, form({ ...MODEL, modelId: (await stored()).id, askStreamUsage: 'false' }))).toEqual({ ok: true, replacedExisting: false });
    expect((await stored()).askStreamUsage).toBe(false);
  });

  it('refuses an edit, state and delete form with no id', async () => {
    await installSession();
    expect(await editModelAction(null, form(MODEL))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(await setModelStateAction(null, form({ scopePrn: ORG, name: 'main', state: 'disabled' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(await deleteModelAction(null, form({ scopePrn: ORG, name: 'main' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(revalidatedPaths).toEqual([]);
  });

  it('refuses a state form and a delete form with no name', async () => {
    await installSession();
    expect(await setModelStateAction(null, form({ scopePrn: ORG, modelId: KEY, state: 'disabled' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(await deleteModelAction(null, form({ scopePrn: ORG, modelId: KEY }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(revalidatedPaths).toEqual([]);
  });

  it('answers relogin with no session, with no refresh', async () => {
    const result = await deleteModelAction(null, form({ scopePrn: ORG, name: 'main', modelId: KEY }));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
    expect(revalidatedPaths).toEqual([]);
  });
});
