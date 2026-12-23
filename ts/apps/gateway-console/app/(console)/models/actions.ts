// SPDX-License-Identifier: Apache-2.0
'use server';

// The vendor key actions of the Models tab (SMA-1019 spec § 5.3). Each write gets its client through
// iamClientsForAction() first, then checks only the fields that formFields names, then runs a pure
// command. None consults mayI(): IAM decides. tests/unit/actions-structure.test.ts holds these rules.
//
// THE CLEAR KEY is an argument of add and replace, and of nothing else: it is never in a result, and
// next.config.ts switches off the argument log of `next dev`.
//
// testKeyAction is not a write. It calls the GATEWAY, so it takes the token from the session and not
// an IAM client. It takes an object, because code calls it and not a form.
import { revalidatePath } from 'next/cache';
import { formFields, invalidFormInput, requestCorrelationId, sessionExpired } from '@paigasus/console-core';
import { getRuntimeConfig } from '../../../lib/config';
import { iamClientsForAction, optionalSession } from '../../../lib/console';
import { testCredential } from '../../../lib/credential-test-client';
import { SETTINGS_PATH } from '../../../lib/settings-path';
import { refreshesAfterMutation } from '../service-accounts/revalidation';
import { addKey, addKeyForm, deleteKey, deleteKeyForm, keyFormFailure, keyStateForm, replaceKey, replaceKeyForm, setKeyState, testKeyInput } from './key-commands';
import type { KeyTestState } from './key-test';
import type { KeyChangeState, KeySaveState } from './view';

const KEY_FIELDS = ['scopePrn', 'name', 'provider', 'baseUrl', 'secret'] as const;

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

/** It changes nothing, so it refreshes no page. */
export async function testKeyAction(input: { readonly scopePrn: string; readonly keyId: string }): Promise<KeyTestState> {
  const session = await optionalSession();
  if (session === null) return { ok: false, error: sessionExpired() };
  const parsed = testKeyInput.safeParse(input);
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  return testCredential({
    baseUrl: getRuntimeConfig().PAIGASUS_SERVICES['gateway'] ?? null,
    bearer: session.accessToken,
    scopePrn: parsed.data.scopePrn,
    credentialId: parsed.data.keyId,
    correlationId: await requestCorrelationId(),
  });
}
