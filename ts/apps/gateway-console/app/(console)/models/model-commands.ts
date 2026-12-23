// SPDX-License-Identifier: Apache-2.0
//
// The commands of the models (SMA-1019 spec § 5.3). Pure and dependency-injected: the actions pass
// in the clients. They take NO mayI: IAM decides.
//
// PutModel REPLACES THE FULL RECORD that has the name, and IAM has no version field. So each write
// sends each field and each price, and IAM clears a price that a request leaves out. A change that
// another person makes between the read and the write of a command is lost.
//
// A price is the decimal TEXT of the person. It is never a number here. An empty price is absent, and
// "0" is a price.
import 'server-only';
import { z } from 'zod';
import { callIam, invalidFormInput, nameField, prnField, type IamClients, type IamResult } from '@paigasus/console-core';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { ModelState } from '@paigasus/sdk/iam/types';
import type { ModelChangeState, ModelSaveState, WriteFailure } from './view';
import { failed, refused, writeFailed } from './write-failure';

type Models = IamClients['models'];
type StoredModel = Awaited<ReturnType<Models['listModels']>>['models'][number];
type Prices = { readonly input?: string | undefined; readonly output?: string | undefined; readonly cacheRead?: string | undefined; readonly cacheWrite?: string | undefined };

/** Digits only: no point, no comma, no sign. IAM checks the range. Nine digits fit a uint32. */
const tokenField = z
  .string()
  .trim()
  .regex(/^[0-9]{1,9}$/)
  .transform(Number);
/** '' is "no price". IAM checks the syntax; this bound only limits the request. */
const priceField = z.string().trim().max(64);

export const addModelForm = z.object({
  scopePrn: prnField,
  name: nameField,
  credentialId: z.string().trim().min(1).max(128),
  /** IAM counts 256 bytes; this bound only limits the request. */
  vendorModel: z.string().trim().min(1).max(1024),
  maxOutputTokens: tokenField,
  contextWindowTokens: tokenField,
  priceInput: priceField,
  priceOutput: priceField,
  priceCacheRead: priceField,
  priceCacheWrite: priceField,
});
/** The same fields. The name says which model, and no field changes the state. */
export const editModelForm = addModelForm;
export const modelStateForm = z.object({ scopePrn: prnField, name: nameField, state: z.enum(['active', 'disabled']) });
export const deleteModelForm = z.object({ scopePrn: prnField, name: nameField });

export type ModelInput = z.infer<typeof addModelForm>;
export type ModelStateInput = z.infer<typeof modelStateForm>;
export type DeleteModelInput = z.infer<typeof deleteModelForm>;

const TOKEN_FIELDS: Readonly<Record<string, string>> = { maxOutputTokens: 'max_output_tokens', contextWindowTokens: 'context_window_tokens' };

/** The answer to an add or edit form that the schema refused. A token limit gets the text at its field. */
export function modelFormFailure(error: z.ZodError): WriteFailure {
  const field = error.issues.map((issue) => TOKEN_FIELDS[String(issue.path[0])]).find((name) => name !== undefined);
  return field === undefined ? { ok: false, error: invalidFormInput() } : refused(ErrorReason.MODEL_FIELD_INVALID, 'invalid-input', { field });
}

/** The model of the scope with exactly this name: a model name compares with case. */
async function storedModel(models: Pick<Models, 'listModels'>, scopePrn: string, name: string): Promise<IamResult<StoredModel | undefined>> {
  const listed = await callIam(() => models.listModels({ scopePrn }));
  return listed.ok ? { ok: true, value: listed.value.models.find((model) => model.name === name) } : listed;
}

const modelNotFound = (): WriteFailure => refused(ErrorReason.NOT_FOUND, 'not-found');

/** The prices that are present. An absent one stays absent. */
function presentPrices(prices: Prices): { input?: string; output?: string; cacheRead?: string; cacheWrite?: string } {
  const { input, output, cacheRead, cacheWrite } = prices;
  return {
    ...(input !== undefined && { input }),
    ...(output !== undefined && { output }),
    ...(cacheRead !== undefined && { cacheRead }),
    ...(cacheWrite !== undefined && { cacheWrite }),
  };
}

const given = (price: string): string | undefined => (price === '' ? undefined : price);

/** The whole record of a form, with the state that the command gives. */
function formRecord(input: ModelInput, state: ModelState) {
  return {
    scopePrn: input.scopePrn,
    name: input.name,
    credentialId: input.credentialId,
    vendorModel: input.vendorModel,
    state,
    maxOutputTokens: input.maxOutputTokens,
    contextWindowTokens: input.contextWindowTokens,
    prices: presentPrices({ input: given(input.priceInput), output: given(input.priceOutput), cacheRead: given(input.priceCacheRead), cacheWrite: given(input.priceCacheWrite) }),
  };
}

/**
 * PutModel replaces a model that has the name, so the list comes first and an existing name is
 * refused. A second admin can add the name between the read and the write. IAM then answers
 * `created = false`, and the result says that the values replaced a model.
 */
export async function addModel(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: ModelInput): Promise<Exclude<ModelSaveState, null>> {
  const before = await storedModel(deps.models, input.scopePrn, input.name);
  if (!before.ok) return failed(before.error);
  if (before.value !== undefined) return refused(ErrorReason.MODEL_DUPLICATE_NAME, 'conflict', { field: 'name' });
  const put = await callIam(() => deps.models.putModel(formRecord(input, ModelState.ACTIVE)));
  return put.ok ? { ok: true, replacedExisting: !put.value.created } : writeFailed(put.error);
}

/**
 * THE FORM DECIDES each field but the state, which is that of the stored model. A name that is gone
 * gets no write: PutModel would make the model again. A small race stays: the model can go away
 * between the read and the write, and the write then makes it again.
 */
export async function editModel(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: ModelInput): Promise<Exclude<ModelSaveState, null>> {
  const before = await storedModel(deps.models, input.scopePrn, input.name);
  if (!before.ok) return failed(before.error);
  const stored = before.value;
  if (stored === undefined) return modelNotFound();
  const put = await callIam(() => deps.models.putModel(formRecord(input, stored.state)));
  return put.ok ? { ok: true, replacedExisting: false } : writeFailed(put.error);
}

/** Disable or enable. It sends the stored record again, with each price, and the new state. */
export async function setModelState(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: ModelStateInput): Promise<Exclude<ModelChangeState, null>> {
  const before = await storedModel(deps.models, input.scopePrn, input.name);
  if (!before.ok) return failed(before.error);
  const stored = before.value;
  if (stored === undefined) return modelNotFound();
  const put = await callIam(() =>
    deps.models.putModel({
      scopePrn: input.scopePrn,
      name: stored.name,
      credentialId: stored.credentialId,
      vendorModel: stored.vendorModel,
      state: input.state === 'active' ? ModelState.ACTIVE : ModelState.DISABLED,
      maxOutputTokens: stored.maxOutputTokens,
      contextWindowTokens: stored.contextWindowTokens,
      prices: presentPrices(stored.prices ?? {}),
    }),
  );
  return put.ok ? { ok: true } : writeFailed(put.error);
}

/** IAM answers `deleted = false` for a name that is gone. That is a success: no model has the name. */
export async function deleteModel(deps: { readonly models: Pick<Models, 'deleteModel'> }, input: DeleteModelInput): Promise<Exclude<ModelChangeState, null>> {
  const deleted = await callIam(() => deps.models.deleteModel({ scopePrn: input.scopePrn, name: input.name }));
  return deleted.ok ? { ok: true } : writeFailed(deleted.error);
}
