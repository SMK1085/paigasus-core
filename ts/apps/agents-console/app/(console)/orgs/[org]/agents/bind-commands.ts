// SPDX-License-Identifier: Apache-2.0
//
// The commands behind bindInboxAction and listBindableServiceAccountsAction (SMA-1001). The input comes
// from the browser and can have any shape, so a check comes first. IAM and the host decide on access.
//
// For the target `me`, the PRN comes from currentPrincipal() on the server. The check drops every other
// key of the target, so a PRN that the browser adds goes nowhere.
import 'server-only';
import { z } from 'zod';
import {
  callIam,
  isUuid,
  organizationPrn,
  parseAgentPrn,
  parseInboxPrn,
  parsePrincipalPrn,
  principalPrn,
  type IamClients,
  type IamResult,
  type Principal,
  resultUnknown,
} from '@paigasus/console-core';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import type { AgentServiceClient } from '@paigasus/sdk/agents';
import { agentPrn } from '../../../../../lib/agent-prn';
import { callAgents } from '../../../../../lib/agents';
import type { BindInboxResult, ServiceAccountChoices, SetupFailure } from './setup-state';

const bindInput = z.object({
  agentPrn: z.string(),
  target: z.discriminatedUnion('kind', [z.object({ kind: z.literal('me') }), z.object({ kind: z.literal('service-account'), prn: z.string() })]),
});

/** IAM's page maximum (application/pagination.rs). */
const PAGE_LIMIT = 200;
/**
 * IAM has no status filter, so the console reads page by page, and stops here. A full last page does not say
 * that the list ends, so exactly 1000 rows gives `truncated: true`, also when the list is complete.
 */
const MAX_ROWS = 1000;
/** The dialog shows this many accounts at most. */
const MAX_SHOWN = 200;

function failureOf(failure: SetupFailure['failure'], error: PaigasusError): SetupFailure {
  return { kind: 'failure', failure, presentation: error.presentation, correlationId: error.correlationId };
}

function resultOf(error: PaigasusError): BindInboxResult {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  if (error.reason === ErrorReason.INBOX_EXISTS) return failureOf('inbox-exists', error);
  if (error.reason === ErrorReason.AGENT_ARCHIVED) return failureOf('agent-archived', error);
  if (error.presentation === 'forbidden') return failureOf('forbidden', error);
  return failureOf(resultUnknown(error) ? 'unknown' : 'other', error);
}

/** redirect() of Next throws an error with this digest. */
function isRedirect(error: unknown): boolean {
  const digest = (error as { digest?: unknown } | null)?.digest;
  return typeof digest === 'string' && digest.startsWith('NEXT_REDIRECT');
}

export type BindDeps = {
  readonly agent: Pick<AgentServiceClient, 'createInbox'>;
  readonly currentPrincipal: () => Promise<IamResult<Principal>>;
};

/**
 * The PRN of the caller, or the result that stops the bind. currentPrincipal() reads the session again,
 * and it redirects when the session ended after the first read. A Server Action must never redirect, so
 * that redirect becomes `relogin` here.
 */
async function callerPrn(read: BindDeps['currentPrincipal']): Promise<{ readonly prn: string } | { readonly stop: BindInboxResult }> {
  let answer: IamResult<Principal>;
  try {
    answer = await read();
  } catch (error) {
    if (!isRedirect(error)) throw error;
    return { stop: { kind: 'relogin' } };
  }
  if (!answer.ok) return { stop: answer.error.presentation === 'relogin' ? { kind: 'relogin' } : failureOf('other', answer.error) };
  if (answer.value.prn === null) return { stop: { kind: 'failure', failure: 'other', presentation: 'generic', correlationId: null } };
  return { prn: answer.value.prn };
}

/** The text of the PRN field: the PRN of a principal, or not. IAM decides what the principal is. */
export function isPrincipalPrn(prn: unknown): boolean {
  return typeof prn === 'string' && parsePrincipalPrn(prn.trim()) !== null;
}

export async function bindInbox(deps: BindDeps, input: unknown): Promise<BindInboxResult> {
  const parsed = bindInput.safeParse(input);
  if (!parsed.success) return { kind: 'invalid' };
  const { target } = parsed.data;
  const agent = parseAgentPrn(parsed.data.agentPrn);
  if (agent === null) return { kind: 'invalid' };

  let principal: string;
  if (target.kind === 'me') {
    const caller = await callerPrn(deps.currentPrincipal);
    if ('stop' in caller) return caller.stop;
    principal = caller.prn;
  } else {
    const account = parsePrincipalPrn(target.prn.trim());
    if (account === null) return { kind: 'invalid' };
    principal = principalPrn(account.id.toLowerCase());
  }

  const result = await callAgents('CreateInbox', () => deps.agent.createInbox({ agentPrn: agentPrn(agent.orgId.toLowerCase(), agent.agentId.toLowerCase()), principalPrn: principal }));
  if (!result.ok) return resultOf(result.error);
  const created = parseInboxPrn(result.value.inbox?.inboxPrn ?? '');
  // A success with no inbox that the page can name: the inbox may exist.
  if (created === null) return { kind: 'failure', failure: 'unknown', presentation: 'generic', correlationId: null };
  return { kind: 'bound', inboxId: created.inboxId.toLowerCase() };
}

/**
 * The active accounts that the organization node owns. An account of a team or a project is not in this
 * list. The read ends at the last page, at MAX_ROWS, and when a page gives no new account.
 */
export async function listServiceAccounts(deps: { readonly serviceAccounts: Pick<IamClients['serviceAccounts'], 'listServiceAccounts'> }, orgId: unknown): Promise<ServiceAccountChoices> {
  if (typeof orgId !== 'string' || !isUuid(orgId)) return { kind: 'unavailable' };
  const ownerPrn = organizationPrn(orgId.toLowerCase());
  const seen = new Set<string>();
  const accounts: { prn: string; name: string }[] = [];
  let complete = false;
  for (let offset = 0; offset < MAX_ROWS && accounts.length <= MAX_SHOWN; offset += PAGE_LIMIT) {
    const listed = await callIam(() => deps.serviceAccounts.listServiceAccounts({ ownerPrn, limit: PAGE_LIMIT, offset: BigInt(offset) }));
    if (!listed.ok) {
      if (listed.error.presentation === 'relogin') return { kind: 'relogin' };
      return { kind: listed.error.presentation === 'forbidden' ? 'forbidden' : 'unavailable' };
    }
    const fresh = listed.value.serviceAccounts.filter((account) => !seen.has(account.prn));
    for (const account of fresh) {
      seen.add(account.prn);
      if (account.status === 'active') accounts.push({ prn: account.prn, name: account.name });
    }
    if (listed.value.serviceAccounts.length < PAGE_LIMIT) {
      complete = true;
      break;
    }
    if (fresh.length === 0) break;
  }
  return { kind: 'ok', accounts: accounts.slice(0, MAX_SHOWN), truncated: !complete || accounts.length > MAX_SHOWN };
}
