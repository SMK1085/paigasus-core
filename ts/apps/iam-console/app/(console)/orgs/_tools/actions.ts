// SPDX-License-Identifier: Apache-2.0
'use server';

// The two Tools panel actions (SMA-917). Each one gets its client through iamClientsForAction()
// and never consults mayI(): IAM decides (spec § 6.3). The refresh rule is in revalidation.ts.
import { revalidatePath } from 'next/cache';
import { deleteToolGrant, deleteToolGrantForm, invalidFormInput, putToolGrant, putToolGrantForm, toolGrantFormInput, type ActionState } from '@paigasus/console-core';
import { iamClientsForAction } from '../../../../lib/console';
import { TENANCY_PATH } from '../../../../lib/tenancy-path';
import { refreshesAfterToolGrant } from './revalidation';

export async function saveToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = putToolGrantForm.safeParse(toolGrantFormInput(form, true));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await putToolGrant({ toolPolicies: clients.value.toolPolicies }, parsed.data);
  if (refreshesAfterToolGrant(result)) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function inheritToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = deleteToolGrantForm.safeParse(toolGrantFormInput(form, false));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await deleteToolGrant({ toolPolicies: clients.value.toolPolicies }, parsed.data);
  if (refreshesAfterToolGrant(result)) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}
