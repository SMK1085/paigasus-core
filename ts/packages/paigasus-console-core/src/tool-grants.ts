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
import { Code } from '@connectrpc/connect';
import { ErrorDomain, reasonFromWire, type PaigasusError } from '@paigasus/sdk/errors';
import { z } from 'zod';
import { ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';
import type { MayI } from './authorize';
import { callIam, neverReachedIam } from './errors';
import { formFields, formValues, prnField, toActionResult, type ActionResult } from './form';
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

/**
 * A request bound only. IAM's limits.max_tools decides what a grant may hold. An operator can
 * configure max_tools higher than this number. The console then refuses a grant above this bound
 * before IAM sees it.
 */
export const MAX_GRANT_NAMES = 2000;
const UINT64_MAX = 18_446_744_073_709_551_615n;
// The refine tests the regex itself, so BigInt never sees a value that is not a decimal number.
const revisionField = z
  .string()
  .trim()
  .regex(/^\d{1,20}$/)
  .refine((value) => /^\d{1,20}$/.test(value) && BigInt(value) <= UINT64_MAX);

export const toolGrantSubjectForm = z.discriminatedUnion('subjectKind', [
  z.object({ subjectKind: z.literal('node'), subject: prnField }),
  z.object({ subjectKind: z.literal('key'), subject: z.string().trim().pipe(z.uuid()) }),
]);
export const putToolGrantForm = z.object({
  grant: toolGrantSubjectForm,
  expectedRevision: revisionField,
  names: z.array(z.string().trim().min(1).max(256)).max(MAX_GRANT_NAMES),
});
export const deleteToolGrantForm = z.object({ grant: toolGrantSubjectForm, expectedRevision: revisionField });
export type PutToolGrantInput = z.infer<typeof putToolGrantForm>;
export type DeleteToolGrantInput = z.infer<typeof deleteToolGrantForm>;

/** Builds the zod input from a form: subjectKind, subject, expectedRevision (formFields) and every `names` field (formValues). */
export function toolGrantFormInput(form: FormData, withNames: boolean): unknown {
  const fields = formFields(form, ['subjectKind', 'subject', 'expectedRevision']);
  const input = { grant: { subjectKind: fields.subjectKind, subject: fields.subject }, expectedRevision: fields.expectedRevision };
  return withNames ? { ...input, names: formValues(form, 'names') } : input;
}

const REJECTION_PRIORITY = ['tool-grant-subject-invalid', 'tool-grant-subject-archived', 'tool-grant-exceeds-parent', 'tool-grant-unknown-tool', 'tool-grant-set-too-large'];

/**
 * The rejection with the highest priority. IAM answered OK with a rejection; the console reports it
 * in the shape of a precondition failure. The user never sees IAM's message.
 */
export function toolGrantRejection(rejections: readonly { readonly reason: string; readonly message: string }[]): PaigasusError {
  const picked = REJECTION_PRIORITY.map((reason) => rejections.find((entry) => entry.reason === reason)).find((entry) => entry !== undefined) ?? rejections[0];
  if (picked === undefined) return unusableAnswer('IAM gave no rejection reason.');
  const raw = picked.reason;
  return {
    ...neverReachedIam({
      presentation: 'invalid-input',
      message: 'IAM refused the change.',
      transport: { kind: 'grpc', code: Code.FailedPrecondition, codeName: 'FailedPrecondition' },
    }),
    domain: ErrorDomain.IAM,
    rawDomain: 'iam.paigasus.io',
    reason: reasonFromWire(raw),
    rawReason: raw,
  };
}

// IAM answered OK, but the console cannot use the answer.
function unusableAnswer(message: string): PaigasusError {
  return neverReachedIam({ presentation: 'generic', message, transport: { kind: 'grpc', code: Code.Internal, codeName: 'Internal' } });
}

type WriteAnswer = {
  readonly result:
    | { readonly case: 'accepted' }
    | { readonly case: 'rejected'; readonly value: { readonly rejections: readonly { readonly reason: string; readonly message: string }[] } }
    | { readonly case: undefined };
};

function writeResultOf(answer: WriteAnswer): ActionResult {
  switch (answer.result.case) {
    case 'accepted':
      return { ok: true };
    case 'rejected':
      return { ok: false, error: toolGrantRejection(answer.result.value.rejections) };
    default:
      return { ok: false, error: unusableAnswer('IAM gave no result.') };
  }
}

/** Sends the names exactly as given. IAM canonicalises them. A revision mismatch is gRPC ABORTED, which callIam maps. */
export async function putToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'putToolGrant'> }, input: PutToolGrantInput): Promise<ActionResult> {
  const result = await callIam(() => deps.toolPolicies.putToolGrant({ subject: subjectToPb(grantSubjectRef(input.grant)), names: [...input.names], expectedRevision: BigInt(input.expectedRevision) }));
  return result.ok ? writeResultOf(result.value) : toActionResult(result);
}

export async function deleteToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'deleteToolGrant'> }, input: DeleteToolGrantInput): Promise<ActionResult> {
  const result = await callIam(() => deps.toolPolicies.deleteToolGrant({ subject: subjectToPb(grantSubjectRef(input.grant)), expectedRevision: BigInt(input.expectedRevision) }));
  return result.ok ? writeResultOf(result.value) : toActionResult(result);
}

function grantSubjectRef(grant: z.infer<typeof toolGrantSubjectForm>): ToolGrantSubjectRef {
  return grant.subjectKind === 'node' ? { kind: 'node', prn: grant.subject } : { kind: 'key', id: grant.subject };
}
