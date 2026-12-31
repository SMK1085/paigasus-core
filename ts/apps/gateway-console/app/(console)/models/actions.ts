// SPDX-License-Identifier: Apache-2.0
'use server';

// The vendor key, model and grant actions of the Models tab (SMA-1019 spec § 5.3). Each one gets its client through
// iamClientsForAction() first, then checks only the fields that formFields names, then runs a pure
// command. None consults mayI(): IAM decides. tests/unit/actions-structure.test.ts holds these rules.
//
// THE CLEAR KEY is an argument of add and replace, and of nothing else: it is never in a result, and
// next.config.ts switches off the argument log of `next dev`.
//
// The key test is NOT an action: see lib/credential-test-route.ts.
//
// loadGrantPanelAction is the ONE exception to the order: code calls it with an object, not a form,
// and it only reads, so it calls no revalidatePath. It is an action, and not page data, because the
// grants of a model load only when the panel opens.
import { revalidatePath } from 'next/cache';
import { formFields, invalidFormInput } from '@paigasus/console-core';
import { iamClientsForAction } from '../../../lib/console';
import { SETTINGS_PATH } from '../../../lib/settings-path';
import { refreshesAfterMutation } from '../service-accounts/revalidation';
import { deleteGrant, grantForm, putGrant } from './grant-commands';
import { grantPanelInput, loadGrantPanel } from './grantees';
import { addKey, addKeyForm, deleteKey, deleteKeyForm, keyFormFailure, keyStateForm, replaceKey, replaceKeyForm, setKeyState } from './key-commands';
import { addModel, addModelForm, deleteModel, deleteModelForm, editModel, editModelForm, modelFormFailure, modelStateForm, setModelState } from './model-commands';
import type { GrantChangeState, GrantPanelData, KeyChangeState, KeySaveState, ModelChangeState, ModelSaveState } from './view';

const KEY_FIELDS = ['scopePrn', 'name', 'provider', 'baseUrl', 'secret'] as const;
const MODEL_FIELDS = [
  'scopePrn',
  'name',
  'credentialId',
  'vendorModel',
  'maxOutputTokens',
  'contextWindowTokens',
  'priceInput',
  'priceOutput',
  'priceCacheRead',
  'priceCacheWrite',
  'apiSupport',
  'askStreamUsage',
] as const;

export async function addKeyAction(_previous: KeySaveState, form: FormData): Promise<KeySaveState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = addKeyForm.safeParse(formFields(form, KEY_FIELDS));
  if (!parsed.success) return keyFormFailure(parsed.error);
  const result = await addKey({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function replaceKeyAction(_previous: KeySaveState, form: FormData): Promise<KeySaveState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = replaceKeyForm.safeParse(formFields(form, [...KEY_FIELDS, 'keyId']));
  if (!parsed.success) return keyFormFailure(parsed.error);
  const result = await replaceKey({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function setKeyStateAction(_previous: KeyChangeState, form: FormData): Promise<KeyChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = keyStateForm.safeParse(formFields(form, ['scopePrn', 'keyId', 'state']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await setKeyState({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function deleteKeyAction(_previous: KeyChangeState, form: FormData): Promise<KeyChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = deleteKeyForm.safeParse(formFields(form, ['scopePrn', 'keyId', 'name']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await deleteKey({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function addModelAction(_previous: ModelSaveState, form: FormData): Promise<ModelSaveState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = addModelForm.safeParse(formFields(form, MODEL_FIELDS));
  if (!parsed.success) return modelFormFailure(parsed.error);
  const result = await addModel({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function editModelAction(_previous: ModelSaveState, form: FormData): Promise<ModelSaveState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = editModelForm.safeParse(formFields(form, [...MODEL_FIELDS, 'modelId']));
  if (!parsed.success) return modelFormFailure(parsed.error);
  const result = await editModel({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function setModelStateAction(_previous: ModelChangeState, form: FormData): Promise<ModelChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = modelStateForm.safeParse(formFields(form, ['scopePrn', 'modelId', 'name', 'state']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await setModelState({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function deleteModelAction(_previous: ModelChangeState, form: FormData): Promise<ModelChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = deleteModelForm.safeParse(formFields(form, ['scopePrn', 'modelId', 'name']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await deleteModel({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function loadGrantPanelAction(input: { readonly scopePrn: string; readonly modelId: string }): Promise<GrantPanelData> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = grantPanelInput.safeParse(input);
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  return loadGrantPanel({ models: clients.value.models, tenancy: clients.value.tenancy }, parsed.data);
}

export async function putGrantAction(_previous: GrantChangeState, form: FormData): Promise<GrantChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = grantForm.safeParse(formFields(form, ['modelId', 'granteePrn']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await putGrant({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function deleteGrantAction(_previous: GrantChangeState, form: FormData): Promise<GrantChangeState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = grantForm.safeParse(formFields(form, ['modelId', 'granteePrn']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await deleteGrant({ models: clients.value.models }, parsed.data);
  if (refreshesAfterMutation(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}
