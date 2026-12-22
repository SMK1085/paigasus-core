// SPDX-License-Identifier: Apache-2.0
'use server';

// Server Action shells (spec § 5.3). Each one gets its client through iamClientsForAction(), which
// reads the session WITHOUT a redirect: a Server Action's redirect leaves the zone (see that
// function's doc comment). tests/unit/actions-structure.test.ts checks that every export calls it,
// and that no export calls the redirecting iamClients(). No action consults mayI(): a hidden button
// is cosmetic, and IAM decides (spec § 6.3). The same test checks that no code in this file names it.
import { revalidatePath } from 'next/cache';
import { formFields, invalidFormInput, neverReachedIam, type ActionState, type IamResult } from '@paigasus/console-core';
import { currentPrincipal, iamClientsForAction } from '../../../lib/console';
import { inviteLink } from '../../../lib/invite';
import { TENANCY_PATH } from '../../../lib/tenancy-path';
import {
  addMember,
  addMemberForm,
  cancelInvite,
  cancelInviteForm,
  inviteMember,
  inviteMemberForm,
  removeMember,
  removeMemberForm,
  renewLink,
  renewLinkForm,
  type InviteLinkState,
} from './_members/commands';
import { editRoles, editRolesForm } from './_members/edit-roles';
import { createOrganization, createOrganizationForm, lookupUserForNode, lookupUserInput, searchUsersForNode, searchUsersInput, type PickerUser } from './commands';

export async function createOrganizationAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = createOrganizationForm.safeParse(formFields(form, ['slug', 'name']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await createOrganization({ tenancy: clients.value.tenancy }, parsed.data);
  if (result.ok) revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

// The member actions (SMA-931 spec § 7.4-7.6). Each revalidates after EVERY run of its command,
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

// SMA-1001: save the difference of the roles. Revalidates after EVERY run, like the other member actions.
export async function editRolesAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = editRolesForm.safeParse({ ...formFields(form, ['principalPrn', 'nodePrn']), base: form.getAll('base'), selected: form.getAll('selected') });
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await editRoles({ authz: clients.value.authz }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

export async function removeMemberAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = removeMemberForm.safeParse(formFields(form, ['principalPrn', 'nodePrn', 'membershipId']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  // The caller PRN comes from the session (WhoAmI), never from the form. An unknown caller makes removeMember refuse.
  const principal = await currentPrincipal();
  const callerPrn = principal.ok ? principal.value.prn : null;
  const result = await removeMember({ tenancy: clients.value.tenancy, authz: clients.value.authz, callerPrn }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

// SMA-930: cancel an invite, or remove a row that is not pending. Revalidates after EVERY run, `not-found`
// included: the invite is gone then, and the refresh removes its row.
export async function cancelInviteAction(_previous: ActionState, form: FormData): Promise<ActionState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = cancelInviteForm.safeParse(formFields(form, ['invitationId']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await cancelInvite({ invitations: clients.value.invitations }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  return result;
}

// IAM issued the token already. A failure to build the link must reach the admin as an error, not as a crash.
async function linkState(value: { readonly token: string; readonly email: string; readonly expiresAt: string }): Promise<InviteLinkState> {
  try {
    return { ok: true, link: await inviteLink(value.token), email: value.email, expiresAt: value.expiresAt };
  } catch {
    return { ok: false, error: neverReachedIam({ presentation: 'generic', message: 'The link could not be built.', transport: { kind: 'http', status: 500 } }) };
  }
}

// SMA-974: invite an email and give the link. Revalidates after EVERY run, like the member actions: a login in
// between can make the refusal stale, and the refresh shows the real state. The link goes to the browser once, in this result.
export async function inviteMemberAction(_previous: InviteLinkState, form: FormData): Promise<InviteLinkState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = inviteMemberForm.safeParse(formFields(form, ['inviteEmail', 'nodePrn', 'role']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await inviteMember({ invitations: clients.value.invitations }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  if (!result.ok) return result;
  return linkState(result.value);
}

// SMA-974: make the link of an invite, or a new one. Revalidates after EVERY run, `not-found` included: the row
// is gone then, and a success changes its "Link" column. The link goes to the browser once, in this result.
export async function renewLinkAction(_previous: InviteLinkState, form: FormData): Promise<InviteLinkState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return clients;
  const parsed = renewLinkForm.safeParse(formFields(form, ['invitationId']));
  if (!parsed.success) return { ok: false, error: invalidFormInput() };
  const result = await renewLink({ invitations: clients.value.invitations }, parsed.data);
  revalidatePath(TENANCY_PATH, 'layout');
  if (!result.ok) return result;
  return linkState(result.value);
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
