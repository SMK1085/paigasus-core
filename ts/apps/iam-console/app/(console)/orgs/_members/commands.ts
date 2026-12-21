// SPDX-License-Identifier: Apache-2.0
//
// The member commands (SMA-931 spec § 7.4-7.6a): add, change role, remove. SMA-930 adds the cancel of an invite,
// SMA-974 the new link of an invite. A command takes its IAM
// clients as ports and takes NO mayI: IAM decides. Each command first rebuilds the canonical node PRN and
// principal PRN (plan D4), so a form that spells a UUID in upper case still finds its grants, and a PRN
// that does not parse reaches IAM not at all.
//
// The write order never leaves a member without access by accident (spec 7.5): change role grants the new
// key first, then revokes the old one. Remove revokes every grant at the node, then detaches. One case
// reverses that: an admin that removes its OWN row detaches first, because its admin grant may be its only
// source of the detach permission (SMA-931 CodeRabbit thread, self-removal). An unknown caller
// refuses before any write, because the order depends on who the caller is. The last-admin guard (spec 7.6a) re-reads the admin grants before any write. Two admins can still pass it
// at the same moment: IAM does not prevent it yet (SMA-932).
import 'server-only';
import { z } from 'zod';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import {
  callIam,
  invalidFormInput,
  neverReachedIam,
  organizationPrn,
  parsePrincipalPrn,
  parseTenancyPrn,
  principalPrn as buildPrincipalPrn,
  projectPrn,
  prnField,
  teamPrn,
  toActionResult,
  type ActionResult,
  type IamClients,
  type IamResult,
} from '@paigasus/console-core';
import { readBounded } from '../../../../lib/bounded-read';
import { timestampIso } from '../../../../lib/time';
import { INVITES_COPY } from './invites';
import { CONSOLE_RULE_KEY, LEVEL_ROLE_KEYS, MEMBERS_COPY, type ConsoleRule, type NodeLevel } from './roles';

type Authz = IamClients['authz'];

const levelRole = z.enum(['admin', 'member']);

export const addMemberForm = z.object({ principalPrn: prnField, nodePrn: prnField, role: levelRole.nullable() });
export type AddMemberInput = z.infer<typeof addMemberForm>;

export const changeRoleForm = z.object({ principalPrn: prnField, nodePrn: prnField, role: levelRole });
export type ChangeRoleInput = z.infer<typeof changeRoleForm>;

/** A grant-only row has no membership: its form field is empty, and the empty text means "no detach" (R4). */
export const removeMemberForm = z.object({
  principalPrn: prnField,
  nodePrn: prnField,
  membershipId: z
    .string()
    .trim()
    .max(64)
    .nullable()
    .transform((value) => (value === '' ? null : value)),
});
export type RemoveMemberInput = z.infer<typeof removeMemberForm>;

type Target = { readonly level: NodeLevel; readonly nodePrn: string; readonly principalPrn: string };

/** The canonical PRN and the level of the node, or null when the PRN does not name an organization, team or project. */
function resolveNode(rawNode: string): { readonly level: NodeLevel; readonly nodePrn: string } | null {
  const node = parseTenancyPrn(rawNode);
  if (node === null) return null;
  if (node.kind === 'organization') return { level: 'organization', nodePrn: organizationPrn(node.orgId) };
  if (node.kind === 'team') return { level: 'team', nodePrn: teamPrn(node.orgId, node.id) };
  if (node.kind === 'project') return { level: 'project', nodePrn: projectPrn(node.orgId, node.id) };
  return null;
}

/** The canonical PRNs and the level of the node, or null when either PRN does not name what it must. */
function resolveTarget(rawNode: string, rawPrincipal: string): Target | null {
  const node = resolveNode(rawNode);
  const principal = parsePrincipalPrn(rawPrincipal);
  if (node === null || principal === null) return null;
  return { ...node, principalPrn: buildPrincipalPrn(principal.id) };
}

function withRule(error: PaigasusError, rule: ConsoleRule): PaigasusError {
  return { ...error, metadata: { ...error.metadata, [CONSOLE_RULE_KEY]: rule } };
}

/** The refusal of spec 7.6a. IAM never sent it: it is a console error with no correlation id. */
export function lastAdminError(level: NodeLevel): PaigasusError {
  const error = neverReachedIam({ presentation: 'conflict', message: MEMBERS_COPY.lastAdmin(level), transport: { kind: 'http', status: 409 } });
  return withRule(error, 'last-admin');
}

/** The session did not name the caller, so a self-removal cannot be told apart. Nothing was written. */
function callerUnknown(): PaigasusError {
  const error = neverReachedIam({ presentation: 'generic', message: MEMBERS_COPY.callerUnknown, transport: { kind: 'http', status: 422 } });
  return withRule(error, 'caller-unknown');
}

/** The read of the grants hit the row cap. Nothing was written. */
function grantsTooMany(): PaigasusError {
  const error = neverReachedIam({ presentation: 'generic', message: MEMBERS_COPY.tooManyGrants, transport: { kind: 'http', status: 422 } });
  return withRule(error, 'too-many-grants');
}

type GrantRow = { readonly id: string; readonly roleKey: string; readonly scopePrn: string; readonly principalPrn: string };

/** Every grant of the principal at the node. The rows are checked too, because an old IAM ignores filters. */
async function readGrants(authz: Pick<Authz, 'listRoleGrants'>, target: Target): Promise<IamResult<readonly GrantRow[]>> {
  const read = await readBounded((limit, offset) => callIam(async () => (await authz.listRoleGrants({ principalPrn: target.principalPrn, scopePrn: target.nodePrn, limit, offset })).grants));
  if (!read.ok) return read;
  // A cut-off read cannot prove it holds every grant, so no write may rest on it.
  if (read.value.truncated) return { ok: false, error: grantsTooMany() };
  return { ok: true, value: read.value.rows.filter((grant) => grant.scopePrn === target.nodePrn && grant.principalPrn === target.principalPrn) };
}

/** Spec 7.6a: refuse when the target is the only holder of the admin key at the node (any principal kind). */
async function checkLastAdmin(authz: Pick<Authz, 'listRoleGrants'>, target: Target, adminKey: string): Promise<PaigasusError | null> {
  const read = await readBounded((limit, offset) => callIam(async () => (await authz.listRoleGrants({ scopePrn: target.nodePrn, roleKey: adminKey, limit, offset })).grants));
  if (!read.ok) return read.error;
  const holders = new Set(read.value.rows.filter((grant) => grant.roleKey === adminKey && grant.scopePrn === target.nodePrn).map((grant) => grant.principalPrn));
  // Fail closed: refuse unless some OTHER principal holds the admin key. Zero holders refuses too.
  return [...holders].every((holder) => holder === target.principalPrn) ? lastAdminError(target.level) : null;
}

/** Revokes the grants in order. A `not-found` is a race with another admin and counts as success. */
async function revokeAll(authz: Pick<Authz, 'revokeRole'>, grants: readonly GrantRow[]): Promise<PaigasusError | null> {
  for (const grant of grants) {
    const revoked = await callIam(() => authz.revokeRole({ id: grant.id }));
    if (!revoked.ok && revoked.error.presentation !== 'not-found') return revoked.error;
  }
  return null;
}

/** Spec 7.4: attach, then give the role. A membership that exists already is not a failure. */
export async function addMember(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'attachMembership'>; readonly authz: Pick<Authz, 'grantRole'> }, input: AddMemberInput): Promise<ActionResult> {
  const target = resolveTarget(input.nodePrn, input.principalPrn);
  if (target === null) return { ok: false, error: invalidFormInput() };
  const attached = await callIam(() => deps.tenancy.attachMembership({ principalPrn: target.principalPrn, nodePrn: target.nodePrn }));
  if (!attached.ok && attached.error.reason !== ErrorReason.DUPLICATE_MEMBERSHIP) return { ok: false, error: attached.error };
  if (input.role === null) return { ok: true };
  const roleKey = LEVEL_ROLE_KEYS[target.level][input.role];
  const granted = await callIam(() => deps.authz.grantRole({ principalPrn: target.principalPrn, roleKey, scopePrn: target.nodePrn }));
  if (!granted.ok) return { ok: false, error: withRule(granted.error, attached.ok ? 'role-not-given' : 'member-exists-role-not-given') };
  return { ok: true };
}

/** Spec 7.5: grant the new key first, then revoke the grant of the other level key. Other roles stay. */
export async function changeRole(deps: { readonly authz: Pick<Authz, 'grantRole' | 'listRoleGrants' | 'revokeRole'> }, input: ChangeRoleInput): Promise<ActionResult> {
  const target = resolveTarget(input.nodePrn, input.principalPrn);
  if (target === null) return { ok: false, error: invalidFormInput() };
  const keys = LEVEL_ROLE_KEYS[target.level];
  const otherRole = input.role === 'admin' ? 'member' : 'admin';
  const held = await readGrants(deps.authz, target);
  if (!held.ok) return { ok: false, error: held.error };
  if (input.role === 'member' && held.value.some((grant) => grant.roleKey === keys.admin)) {
    const refused = await checkLastAdmin(deps.authz, target, keys.admin);
    if (refused !== null) return { ok: false, error: refused };
  }
  const granted = await callIam(() => deps.authz.grantRole({ principalPrn: target.principalPrn, roleKey: keys[input.role], scopePrn: target.nodePrn }));
  if (!granted.ok) return { ok: false, error: granted.error };
  const failure = await revokeAll(
    deps.authz,
    held.value.filter((grant) => grant.roleKey === keys[otherRole]),
  );
  return failure === null ? { ok: true } : { ok: false, error: failure };
}

/**
 * Spec 7.6: revoke every grant of the principal at the node, then detach the membership if there is one.
 * A self-removal (`callerPrn` is the target) detaches first, then revokes: the revoke could take away the
 * permission to detach. `callerPrn` comes from the server session, never from the form. null refuses before any write.
 */
export async function removeMember(
  deps: {
    readonly tenancy: Pick<IamClients['tenancy'], 'detachMembership'>;
    readonly authz: Pick<Authz, 'listRoleGrants' | 'revokeRole'>;
    readonly callerPrn: string | null;
  },
  input: RemoveMemberInput,
): Promise<ActionResult> {
  const target = resolveTarget(input.nodePrn, input.principalPrn);
  if (target === null) return { ok: false, error: invalidFormInput() };
  // Fail closed: without the caller, a self-removal cannot be told from another removal, and the
  // wrong order could leave a membership with no grants.
  const caller = deps.callerPrn === null ? null : parsePrincipalPrn(deps.callerPrn);
  if (caller === null) return { ok: false, error: callerUnknown() };
  const read = await readGrants(deps.authz, target);
  // Plan D5: with no grant API there are no grants to revoke, so only the detach is left.
  if (!read.ok && read.error.presentation !== 'disabled') return { ok: false, error: read.error };
  const held = read.ok ? read.value : [];
  const adminKey = LEVEL_ROLE_KEYS[target.level].admin;
  if (held.some((grant) => grant.roleKey === adminKey)) {
    const refused = await checkLastAdmin(deps.authz, target, adminKey);
    if (refused !== null) return { ok: false, error: refused };
  }
  const selfRemoval = buildPrincipalPrn(caller.id) === target.principalPrn;
  const membershipId = input.membershipId;
  const detach = async (): Promise<ActionResult> => {
    if (membershipId === null) return { ok: true };
    const detached = await callIam(() => deps.tenancy.detachMembership({ id: membershipId }));
    if (!detached.ok && detached.error.presentation === 'not-found') return { ok: true };
    return toActionResult(detached);
  };
  if (selfRemoval) {
    const detached = await detach();
    if (!detached.ok) return detached;
    const failure = await revokeAll(deps.authz, held);
    return failure === null ? { ok: true } : { ok: false, error: failure };
  }
  const failure = await revokeAll(deps.authz, held);
  if (failure !== null) return { ok: false, error: failure };
  return detach();
}

/** An invite id is a UUID from IAM. IAM checks it: the console only bounds the text. */
export const cancelInviteForm = z.object({ invitationId: z.string().trim().min(1).max(64) });
export type CancelInviteInput = z.infer<typeof cancelInviteForm>;

/**
 * SMA-930 spec § 7.2: cancel an invite, or remove a row that is not pending. `not-found` means that a login
 * or another admin was faster. IAM wrote no audit record then, so the admin reads the reason, not "cancelled".
 */
export async function cancelInvite(deps: { readonly invitations: Pick<IamClients['invitations'], 'cancelInvitation'> }, input: CancelInviteInput): Promise<ActionResult> {
  const cancelled = await callIam(() => deps.invitations.cancelInvitation({ id: input.invitationId }));
  if (!cancelled.ok && cancelled.error.presentation === 'not-found') return { ok: false, error: withRule({ ...cancelled.error, message: INVITES_COPY.gone }, 'invite-gone') };
  return toActionResult(cancelled);
}

/** The invite form: IAM trims the email too and keeps its letter case. The role is required (the invite has a role menu). */
export const inviteMemberForm = z.object({ inviteEmail: z.string().trim().min(3).max(320), nodePrn: prnField, role: levelRole });
export type InviteMemberInput = z.infer<typeof inviteMemberForm>;

/**
 * SMA-974 spec § 9.1: invite an email. IAM makes the invite and a link token, and the token leaves this command
 * once, to the action that builds the link. The role is the admin or member key of the node's level. A PRN that
 * does not parse reaches IAM not at all. Every refusal keeps the error of IAM: `invitation-already-exists` has its text.
 */
export async function inviteMember(
  deps: { readonly invitations: Pick<IamClients['invitations'], 'createInvitation'> },
  input: InviteMemberInput,
): Promise<IamResult<{ token: string; email: string; expiresAt: string }>> {
  const node = resolveNode(input.nodePrn);
  if (node === null) return { ok: false, error: invalidFormInput() };
  const roleKey = LEVEL_ROLE_KEYS[node.level][input.role];
  const created = await callIam(() => deps.invitations.createInvitation({ nodePrn: node.nodePrn, email: input.inviteEmail, roleKey }));
  if (!created.ok) return created;
  const { invitation, linkToken } = created.value;
  // IAM always sends both. An answer without them cannot show a link, so it is an error and not an empty view.
  if (invitation === undefined || linkToken === '') {
    return { ok: false, error: neverReachedIam({ presentation: 'generic', message: 'IAM sent no link.', transport: { kind: 'http', status: 502 } }) };
  }
  return { ok: true, value: { token: linkToken, email: invitation.email, expiresAt: timestampIso(invitation.expiresAt) ?? '' } };
}

/** The state of the link action: the link to show once, an error, or nothing yet. */
export type InviteLinkState = { readonly ok: true; readonly link: string; readonly email: string; readonly expiresAt: string } | { readonly ok: false; readonly error: PaigasusError } | null;

export const renewLinkForm = z.object({ invitationId: z.string().trim().min(1).max(64) });
export type RenewLinkInput = z.infer<typeof renewLinkForm>;

/**
 * SMA-974 spec § 9.2: make the link of an invite, or a new one. A new link ends the old one. `not-found`
 * means that a login or another admin was faster: the admin reads the reason. The token is a secret. It
 * leaves this command once, to the action that builds the link.
 */
export async function renewLink(
  deps: { readonly invitations: Pick<IamClients['invitations'], 'renewInvitationLink'> },
  input: RenewLinkInput,
): Promise<IamResult<{ token: string; email: string; expiresAt: string }>> {
  const renewed = await callIam(() => deps.invitations.renewInvitationLink({ id: input.invitationId }));
  if (!renewed.ok) {
    if (renewed.error.presentation === 'not-found') return { ok: false, error: withRule({ ...renewed.error, message: INVITES_COPY.gone }, 'invite-gone') };
    return renewed;
  }
  const { invitation, linkToken } = renewed.value;
  // IAM always sends both. An answer without them cannot show a link, so it is an error and not an empty view.
  if (invitation === undefined || linkToken === '') {
    return { ok: false, error: neverReachedIam({ presentation: 'generic', message: 'IAM sent no link.', transport: { kind: 'http', status: 502 } }) };
  }
  return { ok: true, value: { token: linkToken, email: invitation.email, expiresAt: timestampIso(invitation.expiresAt) ?? '' } };
}
