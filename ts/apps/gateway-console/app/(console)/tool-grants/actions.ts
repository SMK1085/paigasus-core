// SPDX-License-Identifier: Apache-2.0
'use server';

// The two key tool grant actions (SMA-917). Each one gets its client through iamClientsForAction()
// and never consults mayI(): IAM decides. The refresh rule is
// refreshesAfterToolGrant of @paigasus/console-core.
import { revalidatePath } from 'next/cache';
import { deleteToolGrant, deleteToolGrantForm, invalidFormInput, putToolGrant, putToolGrantForm, refreshesAfterToolGrant, toolGrantFormInput, type ActionState } from '@paigasus/console-core';
import { iamClientsForAction } from '../../../lib/console';
import { SETTINGS_PATH } from '../../../lib/settings-path';

export async function saveToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = putToolGrantForm.safeParse(toolGrantFormInput(form, true));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await putToolGrant({ toolPolicies: clients.value.toolPolicies }, parsed.data);
  if (refreshesAfterToolGrant(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}

export async function inheritToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = deleteToolGrantForm.safeParse(toolGrantFormInput(form, false));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await deleteToolGrant({ toolPolicies: clients.value.toolPolicies }, parsed.data);
  if (refreshesAfterToolGrant(result)) revalidatePath(SETTINGS_PATH, 'layout');
  return result;
}
