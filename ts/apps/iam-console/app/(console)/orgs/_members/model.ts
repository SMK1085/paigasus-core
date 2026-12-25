// SPDX-License-Identifier: Apache-2.0
//
// The members model (SMA-931): pure functions that merge the membership and grant lists into one row per
// principal, then filter, sort, count and decide the controls of a row. No IO.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { first, parseOffset, parseSearchText } from '../../../../lib/paging';
import type { UserRow } from '../../../../lib/users';
import { AGENT_HOST_ROLE, LEVEL_ROLE_KEYS, displayName, type NodeLevel } from './roles';

export { displayName };

export type MemberKind = 'user' | 'service-account';
export type MemberGrant = { readonly id: string; readonly roleKey: string };
export type UserInfo = { readonly kind: 'found'; readonly user: UserRow } | { readonly kind: 'unknown' } | { readonly kind: 'unavailable' };
export type MemberRow = {
  readonly principalPrn: string;
  readonly kind: MemberKind;
  readonly membershipId: string | null;
  readonly grants: readonly MemberGrant[];
  /** `null` for a service account. */
  readonly user: UserInfo | null;
};

export type MergeInput = {
  readonly memberships: Readonly<Record<MemberKind, readonly { id: string; principalPrn: string }[]>>;
  readonly grants: Readonly<Record<MemberKind, readonly { id: string; principalPrn: string; roleKey: string }[]>> | null;
};

type Draft = { kind: MemberKind; membershipId: string | null; grants: MemberGrant[] };

/**
 * One row per principal PRN. A PRN in both kind lists makes ONE row and kind `user` wins (pre-flight R2).
 * A principal with grants and no membership is a row with `membershipId` null.
 */
export function mergeMembers(input: MergeInput): MemberRow[] {
  const drafts = new Map<string, Draft>();
  const draft = (prn: string, kind: MemberKind): Draft => {
    let entry = drafts.get(prn);
    if (entry === undefined) {
      entry = { kind, membershipId: null, grants: [] };
      drafts.set(prn, entry);
    }
    return entry;
  };
  // The user list is merged first, so a PRN in both kind lists keeps kind `user`.
  for (const kind of ['user', 'service-account'] as const) {
    for (const membership of input.memberships[kind]) {
      const entry = draft(membership.principalPrn, kind);
      // IAM has one membership per (node, principal), so the first membership id is kept.
      entry.membershipId ??= membership.id;
    }
    for (const grant of input.grants?.[kind] ?? []) {
      const entry = draft(grant.principalPrn, kind);
      if (!entry.grants.some((existing) => existing.id === grant.id)) entry.grants.push({ id: grant.id, roleKey: grant.roleKey });
    }
  }
  return [...drafts].map(([principalPrn, entry]) => ({
    principalPrn,
    kind: entry.kind,
    membershipId: entry.membershipId,
    grants: entry.grants,
    user: entry.kind === 'user' ? { kind: 'unavailable' } : null,
  }));
}

/** Attach the BatchGetUsers result to the user rows. */
export function withUsers(rows: readonly MemberRow[], found: ReadonlyMap<string, UserRow>, lookedUp: ReadonlySet<string>): MemberRow[] {
  return rows.map((row) => {
    if (row.kind !== 'user') return row;
    const user = found.get(row.principalPrn);
    const info: UserInfo = !lookedUp.has(row.principalPrn) ? { kind: 'unavailable' } : user !== undefined ? { kind: 'found', user } : { kind: 'unknown' };
    return { ...row, user: info };
  });
}

export type RoleFilter = { readonly kind: 'all' } | { readonly kind: 'none' } | { readonly kind: 'role'; readonly roleKey: string };

const ROLE_KEY_PATTERN = /^[a-z][a-z0-9_]{0,63}$/;

function roleFilterInvalid(): PaigasusError {
  return {
    presentation: 'invalid-input',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'The role filter is not valid.',
    correlationId: null,
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'http', status: 400 },
  };
}

export function parseRoleFilter(raw: string | readonly string[] | undefined): { ok: true; filter: RoleFilter } | { ok: false; error: PaigasusError } {
  const value = first(raw);
  if (value === undefined || value === '' || value === 'all') return { ok: true, filter: { kind: 'all' } };
  if (value === 'none') return { ok: true, filter: { kind: 'none' } };
  if (ROLE_KEY_PATTERN.test(value)) return { ok: true, filter: { kind: 'role', roleKey: value } };
  return { ok: false, error: roleFilterInvalid() };
}

/** The query string of a Members page: `q`, `role` and `offset`. A refused `q` or `role` is an error. */
export function parseMembersQuery(search: Readonly<Record<string, string | string[] | undefined>>): { ok: true; query: MembersQueryValues } | { ok: false; error: PaigasusError } {
  const q = parseSearchText(search.q);
  if (!q.ok) return q;
  const role = parseRoleFilter(search.role);
  if (!role.ok) return role;
  return { ok: true, query: { q: q.text, role: role.filter, offset: parseOffset(search.offset) } };
}

export type MembersQueryValues = { readonly q: string; readonly role: RoleFilter; readonly offset: number };

export function filterMembers(rows: readonly MemberRow[], q: string, role: RoleFilter): MemberRow[] {
  const needle = q.trim().toLowerCase();
  return rows.filter((row) => {
    if (role.kind === 'none' && row.grants.length > 0) return false;
    if (role.kind === 'role' && !row.grants.some((grant) => grant.roleKey === role.roleKey)) return false;
    if (needle === '') return true;
    const email = row.user !== null && row.user.kind === 'found' ? row.user.user.email : '';
    return displayName(row).toLowerCase().includes(needle) || email.toLowerCase().includes(needle);
  });
}

const encoder = new TextEncoder();

function compareBytes(a: string, b: string): number {
  const left = encoder.encode(a);
  const right = encoder.encode(b);
  const length = Math.min(left.length, right.length);
  for (let i = 0; i < length; i += 1) {
    const diff = (left[i] ?? 0) - (right[i] ?? 0);
    if (diff !== 0) return diff;
  }
  return left.length - right.length;
}

/** D8: users first, then the UTF-8 byte order of the lower-case name, then of the PRN. */
export function sortMembers(rows: readonly MemberRow[]): MemberRow[] {
  return [...rows].sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === 'user' ? -1 : 1;
    return compareBytes(displayName(a).toLowerCase(), displayName(b).toLowerCase()) || compareBytes(a.principalPrn, b.principalPrn);
  });
}

export function roleChoices(rows: readonly MemberRow[]): string[] {
  const keys = new Set<string>();
  for (const row of rows) for (const grant of row.grants) keys.add(grant.roleKey);
  return [...keys].sort(compareBytes);
}

function holdsAdmin(row: MemberRow, level: NodeLevel): boolean {
  return row.grants.some((grant) => grant.roleKey === LEVEL_ROLE_KEYS[level].admin);
}

export function adminCount(rows: readonly MemberRow[], level: NodeLevel): number {
  return rows.filter((row) => holdsAdmin(row, level)).length;
}

export type RowContext = {
  readonly level: NodeLevel;
  readonly rolesKnown: boolean;
  readonly grantApi: boolean;
  readonly canGrant: boolean;
  readonly canRevoke: boolean;
  readonly canDetach: boolean;
  readonly isPlatformAdmin: boolean;
  readonly callerPrn: string | null;
  readonly adminCount: number;
};

export type RowAffordances = {
  readonly editRoles: boolean;
  /** The row holds the only admin role of the node. */
  readonly adminLocked: boolean;
  /** Only a platform admin can change the agent_host role. */
  readonly hostRoleLocked: boolean;
  readonly remove: boolean;
  readonly removeBlocked: boolean;
  readonly ownRow: boolean;
};

export function rowAffordances(row: MemberRow, ctx: RowContext): RowAffordances {
  const hostRole = row.grants.some((grant) => grant.roleKey === AGENT_HOST_ROLE);
  const lastAdmin = holdsAdmin(row, ctx.level) && ctx.adminCount === 1;
  return {
    editRoles: ctx.rolesKnown && ctx.canGrant && ctx.canRevoke,
    adminLocked: lastAdmin,
    hostRoleLocked: !ctx.isPlatformAdmin,
    remove: (ctx.rolesKnown || !ctx.grantApi) && (row.grants.length === 0 || ctx.canRevoke) && (row.membershipId === null || ctx.canDetach) && !(hostRole && !ctx.isPlatformAdmin),
    removeBlocked: lastAdmin,
    ownRow: ctx.callerPrn !== null && ctx.callerPrn === row.principalPrn,
  };
}

export function memberCountLabel(count: number, truncated: boolean): string {
  if (truncated) return `${count}+ members`;
  return count === 1 ? '1 member' : `${count} members`;
}
