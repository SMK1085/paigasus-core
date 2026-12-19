// SPDX-License-Identifier: Apache-2.0
//
// The tool grant view of one subject (SMA-917). Both console apps load it through this module and
// render the plain types below. The view types hold plain data only: no bigint and no proto
// message, so a client component imports them with `import type`.
//
// The enforcement state comes from the GetToolGrant answer. This module makes no other call to
// read the mode. mayI() is cosmetic: IAM decides every read and write.
import 'server-only';
import type { ServiceState } from '@paigasus/discovery/types';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';
import type { MayI } from './authorize';
import { callIam } from './errors';
import type { IamClients } from './iam-clients';

export const TOOL_POLICIES_CAPABILITY = 'iam.tool.policies';

/** True when IAM is available and reports `iam.tool.policies`. Any other state shows no Tools UI. */
export function toolPoliciesCapabilityOf(state: ServiceState): boolean {
  return state.state === 'available' && state.capabilities.includes(TOOL_POLICIES_CAPABILITY);
}

export type ToolGrantSubjectRef = { readonly kind: 'node'; readonly prn: string } | { readonly kind: 'key'; readonly id: string };
export type ToolGrantLevelView = 'organization' | 'team' | 'project';
/** From GetToolGrantResponse.enforcement. 'enforced' and the UNSPECIFIED value show no notice. */
export type EnforcementView = 'enforced' | 'off' | 'log-only' | 'no-tenant-set';
export type StoredNameView = { readonly name: string; readonly state: 'effective' | 'blocked-above' | 'not-in-catalog'; readonly blockedAt: ToolGrantLevelView | null };
export type ParentNameView = { readonly name: string; readonly newNotSelected: boolean };
export type ToolGrantOk = {
  readonly kind: 'ok';
  readonly subject: ToolGrantSubjectRef;
  readonly restricted: boolean;
  /** uint64 as a decimal string; "0" when not restricted. */
  readonly revision: string;
  readonly names: readonly StoredNameView[];
  readonly parentEffective: readonly ParentNameView[];
  readonly setBy: string | null;
  readonly setAtLevel: ToolGrantLevelView | null;
  readonly updatedAt: string | null;
  readonly canManage: boolean;
  readonly enforcement: EnforcementView;
};
export type ToolGrantView = { readonly kind: 'disabled' } | { readonly kind: 'denied' } | { readonly kind: 'error'; readonly error: PaigasusError } | ToolGrantOk;

/** The answer of GetToolGrant. */
export type GetToolGrantResponseShape = Awaited<ReturnType<IamClients['toolPolicies']['getToolGrant']>>;

export type ToolGrantDeps = {
  readonly toolPolicies: Pick<IamClients['toolPolicies'], 'getToolGrant'>;
  readonly mayI: MayI;
  readonly iam: ServiceState;
};
export type ToolGrantParams = {
  readonly subject: ToolGrantSubjectRef;
  /** §5.4: the PRN where ManageToolGrants is checked (org for a team, team for a project, scope for a key). */
  readonly managePrn: string;
  /** false when the subject or its scope node is not active. */
  readonly writable: boolean;
};

export function subjectToPb(subject: ToolGrantSubjectRef): { subject: { case: 'nodePrn'; value: string } | { case: 'apiKeyId'; value: string } } {
  return { subject: subject.kind === 'node' ? { case: 'nodePrn', value: subject.prn } : { case: 'apiKeyId', value: subject.id } };
}

/** UNSPECIFIED gives null. */
export function levelOf(level: ToolGrantLevel): ToolGrantLevelView | null {
  switch (level) {
    case ToolGrantLevel.ORG:
      return 'organization';
    case ToolGrantLevel.TEAM:
      return 'team';
    case ToolGrantLevel.PROJECT:
      return 'project';
    default:
      return null;
  }
}

/** UNSPECIFIED is version skew: IAM from PR 1 never sends it. A wrong notice is worse than none. */
export function enforcementOf(value: ToolGrantEnforcement): EnforcementView {
  switch (value) {
    case ToolGrantEnforcement.LOG_ONLY:
      return 'log-only';
    case ToolGrantEnforcement.OFF:
      return 'off';
    case ToolGrantEnforcement.NO_TENANT_SET:
      return 'no-tenant-set';
    default:
      return 'enforced';
  }
}

function nameStateOf(state: ToolGrantNameState): StoredNameView['state'] {
  switch (state) {
    case ToolGrantNameState.EFFECTIVE:
      return 'effective';
    case ToolGrantNameState.NOT_IN_CATALOG:
      return 'not-in-catalog';
    default:
      // BLOCKED_ABOVE, and UNSPECIFIED (version skew: IAM never sends it).
      return 'blocked-above';
  }
}

function compare(a: string, b: string): number {
  if (a < b) return -1;
  return a > b ? 1 : 0;
}

function isoDate(seconds: bigint): string {
  return new Date(Number(seconds) * 1000).toISOString().slice(0, 10);
}

export function grantViewOf(answer: GetToolGrantResponseShape, subject: ToolGrantSubjectRef): Omit<ToolGrantOk, 'canManage'> {
  const names: StoredNameView[] = answer.names
    .map((entry) => {
      const state = nameStateOf(entry.state);
      return { name: entry.name, state, blockedAt: state === 'blocked-above' ? levelOf(entry.blockedAt) : null };
    })
    .sort((a, b) => compare(a.name, b.name));
  const restricted = answer.restricted;
  return {
    kind: 'ok',
    subject,
    restricted,
    revision: restricted ? answer.revision.toString() : '0',
    names,
    parentEffective: answer.parentEffective.map((entry) => ({ name: entry.name, newNotSelected: entry.newNotSelected })),
    setBy: restricted && answer.setBy !== '' ? answer.setBy : null,
    setAtLevel: restricted ? levelOf(answer.setAtLevel) : null,
    updatedAt: restricted && answer.updatedAt !== undefined ? isoDate(answer.updatedAt.seconds) : null,
    enforcement: enforcementOf(answer.enforcement),
  };
}

export async function loadToolGrant(deps: ToolGrantDeps, params: ToolGrantParams): Promise<ToolGrantView> {
  if (!toolPoliciesCapabilityOf(deps.iam)) return { kind: 'disabled' };
  const [result, mayManage] = await Promise.all([callIam(() => deps.toolPolicies.getToolGrant({ subject: subjectToPb(params.subject) })), deps.mayI('ManageToolGrants', params.managePrn)]);
  if (!result.ok) return result.error.presentation === 'forbidden' ? { kind: 'denied' } : { kind: 'error', error: result.error };
  return { ...grantViewOf(result.value, params.subject), canManage: params.writable && mayManage };
}
