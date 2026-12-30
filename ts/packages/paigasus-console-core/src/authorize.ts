// SPDX-License-Identifier: Apache-2.0
//
// mayI() — the affordance check (spec § 4.6, § 6.3, decision D5). It asks IAM's IsAuthorized about
// the CURRENT principal. A principal may always ask about itself
// (rs/crates/services/paigasus-iam/src/application/authorize.rs:75-80), and IsAuthorized has no
// capability gate (adapters/grpc/authz.rs:81-91). Cedar evaluates the request, so the answer
// follows the resource hierarchy and every custom policy. The app holds NO table of which role
// grants which action.
//
// COSMETIC ONLY. mayI() may hide an affordance. No page and no Server Action refuses anything
// because mayI() said no: every user action calls IAM, and IAM decides.
//
// ONE EXCEPTION READS `answer`. Where IAM does not refuse a read that the page must not make (the
// vendor keys of the gateway console, SMA-1019 C10), the loader asks `mayI.answer`. It gives null,
// not true, when there is no answer, so the loader can fail closed. It shares the memo, so the two
// forms of one question make one IAM call.
//
// IT FAILS OPEN. A failed query answers true and logs `authorize.query_failed`: a button that
// should be hidden then shows, and IAM still denies the action. A null principal (IAM could not
// say who this is) also answers true, for the same reason — and logs `authorize.no_principal`, so
// that answer is never SILENT (review, defect 1). It reaches here two ways, and both are covered:
// a failed WhoAmI call, and a WhoAmI call that succeeded but named no principal (principal-prn.ts).
// The second used to arrive as the empty string, which is not null: every affordance then asked IAM
// `isAuthorized({ principalPrn: '' })`, got InvalidArgument, and rendered anyway.
import 'server-only';
import type { Client } from '@connectrpc/connect';
import type { AuthorizationService } from '@paigasus/sdk/iam';
import { callIam } from './errors';
import type { ConsoleLogger } from './logger';

/**
 * The PascalCase names IAM's Action::parse accepts (rs/crates/libs/paigasus-iam-core/src/authz/action.rs,
 * `as_wire`). A RUNTIME array, not only a type (SMA-630 spec § 5.1): mayI() fails open, so a
 * misspelt name would show its control for ever. tests/unit/action-names.test.ts holds every entry
 * to the Rust wire names, and the e2e world of the IAM console holds its ALL_ACTIONS to this list.
 *
 * SMA-636 added the five names of the gateway settings. SMA-676 added RevokeRole: the gateway zone's
 * "Model access for people" section asks GrantRole and RevokeRole at the org. InvokeModel is
 * deliberately ABSENT: mayI() asks about the current user. The gateway zone asks InvokeModel about a
 * service account through its own fail-closed modelCallState. ListRoleGrants is allowed for self and,
 * since SMA-676 D4, at a scope node where the actor administers roles. SMA-931 reverses the old
 * record "no page shows a control that depends on it": ListRoleGrants is now present so that mayI can
 * ask it (spec 7.1). No page asks it: the members loader calls the RPC. SMA-931 also added ListMemberships for the node overview.
 *
 * SMA-629 added ListOutboxDeadLetters, the Dead letters nav entry's question. SMA-661 added
 * ReplayOutboxDeadLetter: the dead-letters page asks it at Root to show the bulk-replay form and
 * every row's Replay button (SMA-661 spec D4). Bulk replay has no Cedar action of its own; IAM checks
 * ReplayOutboxDeadLetter for it. The answer is cosmetic and fails open, like every answer here.
 * DiscardOutboxDeadLetter stays deliberately ABSENT: it is a separate Cedar action, the console asks
 * no mayI() question about it, and IAM decides each discard anyway (the UI does not pre-judge,
 * SMA-511 spec § 6.3).
 */
export const IAM_ACTIONS = [
  'ListOrganizations',
  'CreateOrganization',
  'RenameOrganization',
  'ArchiveOrganization',
  'RestoreOrganization',
  // SMA-931: the node overview asks ListTeams and ListProjects, with CreateTeam and CreateProject, to show the child row.
  'ListTeams',
  'CreateTeam',
  'RenameTeam',
  'ArchiveTeam',
  'RestoreTeam',
  'ListProjects',
  'CreateProject',
  'RenameProject',
  'ArchiveProject',
  'RestoreProject',
  'AttachMembership',
  'DetachMembership',
  // SMA-931: the node overview asks ListMemberships to show the Members row.
  'ListMemberships',
  // SMA-931: present so that mayI can ask it. No page asks it.
  'ListRoleGrants',
  'ListAuditLog',
  // SMA-1117: the Roles nav entry asks this at Root.
  'ListPolicies',
  // SMA-928: the Users nav entry asks this at Root.
  'SearchUsers',
  // SMA-629: the Dead letters nav entry asks this at Root.
  'ListOutboxDeadLetters',
  // SMA-661: the dead-letters page asks this at Root, for the bulk form and the row Replay buttons.
  // DiscardOutboxDeadLetter is deliberately ABSENT: the console asks no question about discard.
  'ReplayOutboxDeadLetter',
  'CreateServiceAccount',
  'ArchiveServiceAccount',
  'IssueApiKey',
  'RevokeApiKey',
  'GrantRole',
  'RevokeRole',
  // SMA-917: the Tools tab and the key Tools panel ask ReadToolGrants at the subject and ManageToolGrants at the parent.
  'ManageToolGrants',
  'ReadToolGrants',
  // SMA-1001: the agents console asks it at the organization, for Create agent and Bind inbox.
  'ManageAgents',
  // SMA-1041: the agents console asks it at the organization, for the controls of an external agent.
  'ManageExternalAgents',
  // SMA-1019: the Models page of the gateway console asks ManageModels and ManageModelGrants at the
  // owner scope. ReadModels is present so that mayI can ask it. No page asks it.
  'ReadModels',
  'ManageModels',
  'ManageModelGrants',
] as const;

export type IamAction = (typeof IAM_ACTIONS)[number];

export type MayI = (action: IamAction, resourcePrn: string) => Promise<boolean>;

/** A MayI that can also give the answer of IAM itself: null when there is none. */
export type AnsweringMayI = MayI & { readonly answer: (action: IamAction, resourcePrn: string) => Promise<boolean | null> };

export function createMayI(deps: { authz: Pick<Client<typeof AuthorizationService>, 'isAuthorized'>; principalPrn: string | null; logger: Pick<ConsoleLogger, 'appEvent'> }): AnsweringMayI {
  const memo = new Map<string, Promise<boolean | null>>();

  const ask = async (principalPrn: string, action: IamAction, resourcePrn: string): Promise<boolean | null> => {
    const answer = await callIam(() => deps.authz.isAuthorized({ principalPrn, action, resourcePrn }));
    if (answer.ok) return answer.value.allowed;
    deps.logger.appEvent('authorize.query_failed', { action, presentation: answer.error.presentation });
    return null;
  };

  /** No principal to ask about: no answer, like a failed query, and say so in the log. */
  const unnamed = (action: IamAction): Promise<null> => {
    deps.logger.appEvent('authorize.no_principal', { action });
    return Promise.resolve(null);
  };

  const answer = (action: IamAction, resourcePrn: string): Promise<boolean | null> => {
    const principalPrn = deps.principalPrn;
    // The memo covers the unnamed branch too, so a page asking the same question twice logs once.
    // The NUL separator cannot occur in an action name or a PRN, so two pairs never share a key.
    const key = `${action}\u0000${resourcePrn}`;
    let pending = memo.get(key);
    if (pending === undefined) {
      pending = principalPrn === null ? unnamed(action) : ask(principalPrn, action, resourcePrn);
      memo.set(key, pending);
    }
    return pending;
  };

  // mayI itself fails OPEN: no answer is true.
  const mayI: MayI = async (action, resourcePrn) => (await answer(action, resourcePrn)) ?? true;
  return Object.assign(mayI, { answer });
}
