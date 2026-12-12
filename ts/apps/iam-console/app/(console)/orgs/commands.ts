// SPDX-License-Identifier: Apache-2.0
//
// The commands behind this folder's Server Actions (spec § 5.3). A command takes its IAM client as
// a port, so the tier-2 tests call it against the fake IAM with no session and no Next runtime.
// It takes NO mayI: a command cannot refuse an action on the UI's guess. IAM decides (spec § 6.3).
import 'server-only';
import { z } from 'zod';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import {
  callIam,
  invalidFormInput,
  nameField,
  neverReachedIam,
  organizationPrn,
  parseTenancyPrn,
  prnField,
  toActionResult,
  type ActionResult,
  type IamClients,
  type IamResult,
} from '@paigasus/console-core';
import { slugField } from '../../../lib/form';
import { MAX_SEARCH_TEXT } from '../../../lib/paging';
import { toUserRow, type UserRow } from '../../../lib/users';

/** The shape of the form, not IAM's rules. IAM validates the slug grammar and answers with a reason. */
export const createOrganizationForm = z.object({ slug: slugField, name: nameField });
export type CreateOrganizationInput = z.infer<typeof createOrganizationForm>;

export async function createOrganization(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'createOrganization'> }, input: CreateOrganizationInput): Promise<ActionResult> {
  return toActionResult(await callIam(() => deps.tenancy.createOrganization({ slug: input.slug, name: input.name })));
}

export const attachMembershipForm = z.object({ principalPrn: prnField, nodePrn: prnField });
export type AttachMembershipInput = z.infer<typeof attachMembershipForm>;

/** The same for every node: the node PRN is a hidden field of the page that rendered the form. */
export async function attachMembership(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'attachMembership'> }, input: AttachMembershipInput): Promise<ActionResult> {
  return toActionResult(await callIam(() => deps.tenancy.attachMembership({ principalPrn: input.principalPrn, nodePrn: input.nodePrn })));
}

export const detachMembershipForm = z.object({ id: z.string().trim().min(1).max(64) });
export type DetachMembershipInput = z.infer<typeof detachMembershipForm>;

/** IAM finds the membership's node itself and checks DetachMembership against it. */
export async function detachMembership(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'detachMembership'> }, input: DetachMembershipInput): Promise<ActionResult> {
  return toActionResult(await callIam(() => deps.tenancy.detachMembership({ id: input.id })));
}

/** The user picker's row. It is the console's one user shape (lib/users.ts). */
export type PickerUser = UserRow;

const PICKER_LIMIT = 20;

/**
 * A Server Action is a public POST, and TypeScript types do not exist at runtime, so the two picker
 * actions parse their arguments here. The text bound is the one of the Users page (`MAX_SEARCH_TEXT`),
 * and the 2-character minimum is the picker's, enforced on the server too. IAM has no length bound.
 */
export const searchUsersInput = z.object({ nodePrn: prnField, text: z.string().trim().min(2).max(MAX_SEARCH_TEXT), all: z.boolean() });
export const lookupUserInput = z.object({ nodePrn: prnField, email: z.string().trim().min(3).max(320) });

/**
 * The picker's search (SMA-928 spec § 6.2). A Root caller searches every user (`all`). Any other
 * caller searches the organization of the node, so the scope is derived here from the node PRN.
 * A node PRN that does not parse reaches IAM not at all. IAM decides who may search.
 */
export async function searchUsersForNode(
  deps: { readonly users: Pick<IamClients['users'], 'searchUsers'> },
  input: { readonly nodePrn: string; readonly text: string; readonly all: boolean },
): Promise<IamResult<readonly PickerUser[]>> {
  let scopePrn: string | undefined;
  if (!input.all) {
    const node = parseTenancyPrn(input.nodePrn);
    if (node === null) return { ok: false, error: invalidFormInput() };
    scopePrn = organizationPrn(node.orgId);
  }
  const result = await callIam(() => deps.users.searchUsers(scopePrn === undefined ? { query: input.text, limit: PICKER_LIMIT } : { query: input.text, scopePrn, limit: PICKER_LIMIT }));
  if (!result.ok) return result;
  return { ok: true, value: result.value.users.map(toUserRow) };
}

/**
 * IAM answered a successful lookup with no user. That is version skew, not an answer IAM produces, and
 * it is not the fault of the form. It is a generic failure, not `not-found`: the picker reads
 * `not-found` as a missing user or node. `neverReachedIam` fills only the fields that carry no IAM data.
 */
function missingUser(): PaigasusError {
  return neverReachedIam({ presentation: 'generic', message: 'IAM returned no user.', transport: { kind: 'grpc', code: 13, codeName: 'Internal' } });
}

/** The exact-email lookup. IAM checks AttachMembership on the node and answers NOT_FOUND for no match. */
export async function lookupUserForNode(
  deps: { readonly users: Pick<IamClients['users'], 'lookupUserForMembership'> },
  input: { readonly nodePrn: string; readonly email: string },
): Promise<IamResult<PickerUser>> {
  const result = await callIam(() => deps.users.lookupUserForMembership({ nodePrn: input.nodePrn, email: input.email }));
  if (!result.ok) return result;
  const user = result.value.user;
  if (user === undefined) return { ok: false, error: missingUser() };
  return { ok: true, value: toUserRow(user) };
}
