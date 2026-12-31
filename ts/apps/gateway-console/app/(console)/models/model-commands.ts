// SPDX-License-Identifier: Apache-2.0
//
// The commands of the models (SMA-1019 spec § 5.3). Pure and dependency-injected: the actions pass
// in the clients. They take NO mayI: IAM decides.
//
// PutModel REPLACES THE FULL RECORD that has the name, and IAM has no version field. So each write
// sends each field and each price, and IAM clears a price that a request leaves out. The supported API
// and "ask for usage" are different: IAM keeps the stored value when a request leaves one out. A change that
// another person makes between the read and the write of a command is lost.
//
// EDIT, SET STATE AND DELETE act on the model that the page showed: the form sends its id, and a
// stored model with a different id gets no write. IAM keeps the id on an update, and gives a new id
// after a delete and an add. A small race stays: the requests of IAM have no id, only the name, so
// another person can delete the model and add the name again between the read and the write.
//
// A price is the decimal TEXT of the person. It is never a number here. An empty price is absent, and
// "0" is a price.
import 'server-only';
import { z } from 'zod';
import { callIam, invalidFormInput, nameField, prnField, type IamClients, type IamResult } from '@paigasus/console-core';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { ModelApiSupport, ModelState } from '@paigasus/sdk/iam/types';
import type { ApiSupportName, ModelChangeState, ModelSaveState, WriteFailure } from './view';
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
/** The id of the model that the page showed. */
export const modelIdField = z.string().trim().min(1).max(128);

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
  /**
   * A key that is not of the OpenAI family has no select. The form then sends `unspecified` to clear
   * the value of a model that has one, and no field for any other model. FormData gives null.
   */
  apiSupport: z
    .enum(['chat_completions', 'responses', 'both', 'unspecified'])
    .nullish()
    .transform((value) => value ?? undefined),
  /**
   * The setting "ask for usage in chat streams" (SMA-1155). The form of a key of the OpenAI family
   * always sends it, because an unchecked checkbox sends no field. FormData gives null for none.
   */
  askStreamUsage: z
    .enum(['true', 'false'])
    .nullish()
    .transform((value) => (value == null ? undefined : value === 'true')),
});
/** The fields of add, and the id of the model. No field changes the name or the state. */
export const editModelForm = addModelForm.extend({ modelId: modelIdField });
export const modelStateForm = z.object({ scopePrn: prnField, modelId: modelIdField, name: nameField, state: z.enum(['active', 'disabled']) });
export const deleteModelForm = z.object({ scopePrn: prnField, modelId: modelIdField, name: nameField });

export type ModelInput = z.infer<typeof addModelForm>;
export type EditModelInput = z.infer<typeof editModelForm>;
export type ModelStateInput = z.infer<typeof modelStateForm>;
export type DeleteModelInput = z.infer<typeof deleteModelForm>;

/** A field of the add and edit schema, and the field name that IAM gives it. */
const IAM_FIELDS: Readonly<Record<string, string>> = {
  name: 'name',
  credentialId: 'credential_id',
  vendorModel: 'vendor_model',
  maxOutputTokens: 'max_output_tokens',
  contextWindowTokens: 'context_window_tokens',
  priceInput: 'prices.input',
  priceOutput: 'prices.output',
  priceCacheRead: 'prices.cache_read',
  priceCacheWrite: 'prices.cache_write',
  apiSupport: 'api_support',
  askStreamUsage: 'ask_stream_usage',
};

/**
 * The answer to an add or edit form that the schema refused: the reason of IAM at the first field
 * that the form has an input for. A refused scope PRN or model id gets the general text.
 */
export function modelFormFailure(error: z.ZodError): WriteFailure {
  const field = error.issues.map((issue) => IAM_FIELDS[String(issue.path[0])]).find((name) => name !== undefined);
  if (field === undefined) return { ok: false, error: invalidFormInput() };
  return refused(field === 'name' ? ErrorReason.MODEL_NAME_INVALID : ErrorReason.MODEL_FIELD_INVALID, 'invalid-input', { field });
}

/** The models of the scope. */
async function storedModels(models: Pick<Models, 'listModels'>, scopePrn: string): Promise<IamResult<readonly StoredModel[]>> {
  const listed = await callIam(() => models.listModels({ scopePrn }));
  return listed.ok ? { ok: true, value: listed.value.models } : listed;
}

/** A model name compares with case. */
const named = (models: readonly StoredModel[], name: string): StoredModel | undefined => models.find((model) => model.name === name);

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

const API_SUPPORT: Readonly<Record<ApiSupportName | 'unspecified', ModelApiSupport>> = {
  unspecified: ModelApiSupport.UNSPECIFIED,
  chat_completions: ModelApiSupport.CHAT_COMPLETIONS,
  responses: ModelApiSupport.RESPONSES,
  both: ModelApiSupport.BOTH,
};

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
    // Absent keeps the stored value in IAM. UNSPECIFIED clears it.
    ...(input.apiSupport !== undefined && { apiSupport: API_SUPPORT[input.apiSupport] }),
    // Absent keeps the stored value in IAM. `false` is a value, and it clears the setting.
    ...(input.askStreamUsage !== undefined && { askStreamUsage: input.askStreamUsage }),
  };
}

/**
 * PutModel replaces a model that has the name, so the list comes first and an existing name is
 * refused. A second admin can add the name between the read and the write. IAM then answers
 * `created = false`, and the result says that the values replaced a model.
 */
export async function addModel(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: ModelInput): Promise<Exclude<ModelSaveState, null>> {
  const before = await storedModels(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  if (named(before.value, input.name) !== undefined) return refused(ErrorReason.MODEL_DUPLICATE_NAME, 'conflict', { field: 'name' });
  const put = await callIam(() => deps.models.putModel(formRecord(input, ModelState.ACTIVE)));
  return put.ok ? { ok: true, replacedExisting: !put.value.created } : writeFailed(put.error);
}

/**
 * THE FORM DECIDES each field but the state, which is that of the stored model. A name that is gone,
 * or that has a different id, gets no write: PutModel would make the model again, or replace the
 * other one. A model that goes away between the read and the write is made again.
 */
export async function editModel(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: EditModelInput): Promise<Exclude<ModelSaveState, null>> {
  const before = await storedModels(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  const stored = named(before.value, input.name);
  if (stored?.id !== input.modelId) return modelNotFound();
  const put = await callIam(() => deps.models.putModel(formRecord(input, stored.state)));
  return put.ok ? { ok: true, replacedExisting: false } : writeFailed(put.error);
}

/** Disable or enable. It sends the stored record again, with each price, and the new state. */
export async function setModelState(deps: { readonly models: Pick<Models, 'listModels' | 'putModel'> }, input: ModelStateInput): Promise<Exclude<ModelChangeState, null>> {
  const before = await storedModels(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  const stored = named(before.value, input.name);
  if (stored?.id !== input.modelId) return modelNotFound();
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

/**
 * A model that is already gone is a success: no model has the name or the id. When the name and the
 * id no longer belong to one model, another admin changed it, and nothing is deleted.
 */
export async function deleteModel(deps: { readonly models: Pick<Models, 'listModels' | 'deleteModel'> }, input: DeleteModelInput): Promise<Exclude<ModelChangeState, null>> {
  const before = await storedModels(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  const stored = named(before.value, input.name);
  if (stored === undefined && !before.value.some((model) => model.id === input.modelId)) return { ok: true };
  if (stored?.id !== input.modelId) return modelNotFound();
  const deleted = await callIam(() => deps.models.deleteModel({ scopePrn: input.scopePrn, name: stored.name }));
  return deleted.ok ? { ok: true } : writeFailed(deleted.error);
}
