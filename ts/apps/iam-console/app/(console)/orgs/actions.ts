// SPDX-License-Identifier: Apache-2.0
'use server';

// Server Action shells (spec § 5.3). Each one gets its client through iamClientsForAction(), which
// reads the session WITHOUT a redirect: a Server Action's redirect leaves the zone (see that
// function's doc comment). tests/unit/actions-structure.test.ts checks that every export calls it,
// and that no export calls the redirecting iamClients(). No action consults mayI(): a hidden button
// is cosmetic, and IAM decides (spec § 6.3). The same test checks that no code in this file names it.
import { revalidatePath } from 'next/cache';
import { formFields, invalidFormInput, type ActionState, type IamResult } from '@paigasus/console-core';
import { iamClientsForAction } from '../../../lib/console';
import { TENANCY_PATH } from '../../../lib/tenancy-path';
import { addMember, addMemberForm, changeRole, changeRoleForm, removeMember, removeMemberForm } from './_members/commands';
import {
  attachMembership,
  attachMembershipForm,
  createOrganization,
  createOrganizationForm,
  detachMembership,
  detachMembershipForm,
  lookupUserForNode,
  lookupUserInput,
  searchUsersForNode,
  searchUsersInput,
  type PickerUser,
} from './commands';

export async function createOrganizationAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = createOrganizationForm.safeParse(formFields(form, ['slug', 'name']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await createOrganization({ tenancy: clients.value.tenancy }, parsed.data);
  if (result.ok) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function attachMembershipAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = attachMembershipForm.safeParse(formFields(form, ['principalPrn', 'nodePrn']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await attachMembership({ tenancy: clients.value.tenancy }, parsed.data);
  if (result.ok) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function detachMembershipAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = detachMembershipForm.safeParse(formFields(form, ['id']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await detachMembership({ tenancy: clients.value.tenancy }, parsed.data);
  if (result.ok) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

// The three member actions (SMA-931 spec § 7.4-7.6). Each revalidates after EVERY run of its command,
// success or failure (plan D7): a failed second step leaves a write behind, and the next load shows it.
export async function addMemberAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = addMemberForm.safeParse(formFields(form, ['principalPrn', 'nodePrn', 'role']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await addMember({ tenancy: clients.value.tenancy, authz: clients.value.authz }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function changeRoleAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = changeRoleForm.safeParse(formFields(form, ['principalPrn', 'nodePrn', 'role']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await changeRole({ authz: clients.value.authz }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function removeMemberAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = removeMemberForm.safeParse(formFields(form, ['principalPrn', 'nodePrn', 'membershipId']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await removeMember({ tenancy: clients.value.tenancy, authz: clients.value.authz }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

// The user picker's two calls (SMA-928 spec § 6.2). The browser never calls IAM: the picker calls these.
export async function searchUsersAction(nodePrn: string, text: string, all: boolean): Promise<IamResult<readonly PickerUser[]>> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = searchUsersInput.safeParse({ nodePrn, text, all });
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  return searchUsersForNode({ users: clients.value.users }, parsed.data);
}

export async function lookupUserAction(nodePrn: string, email: string): Promise<IamResult<PickerUser>> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = lookupUserInput.safeParse({ nodePrn, email });
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  return lookupUserForNode({ users: clients.value.users }, parsed.data);
}
