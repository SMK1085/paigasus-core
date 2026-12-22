// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents/[agent]. It checks the capability `agents.registry` first. It also reports `agents.operations`: only then does a row link to the inbox page.
//
// A row of the inbox table links to the inbox page only when the caller may open that inbox. ListInboxes
// needs ReadAgents, and GetOperatedInbox needs ownership or ManageAgents on the org, so an inbox of the
// list is not always an inbox that the caller may open. The loader makes ONE call, ListOperatedInboxes with
// the agent and a page size of 2, and decides from the access of the rows:
//   - The table `inbox` has UNIQUE (agent_id, principal_id) (migration m0001). An agent has one inbox for
//     each principal, so a caller who is not an admin gets at most one row: their own inbox.
//   - An admin (ManageAgents) gets every inbox of the agent, and may open every one. At most one of them
//     has the access OWNER, so two rows hold at least one row with ADMIN or ADMIN_SERVICE_ACCOUNT.
//   - So: a row with an admin access means "link every row". Otherwise the caller is not an admin, and
//     only the returned rows (at most one) have a link. An admin whose own inbox is the only one gets one
//     OWNER row and a link on that row, which is the only row of the table too.
// It asks only when the host has `agents.operations` and the page has an inbox. A failed call gives no link.
// It calls GetAgent. Then it checks that the agent belongs to the organization of the URL and that the
// answer names the agent of the URL. Only after these checks does it call ListInboxes, so a wrong
// organization costs one call and shows no text.
// The host answers an unknown agent id with PermissionDenied, so that case is an `error`, not `not-found`.
import 'server-only';
import { organizationPrn, parseAgentPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { InboxAccess, type Agent, type Inbox } from '@paigasus/sdk/agents';
import { agentClient, callAgents, operatorClient, type AgentsResult } from '../../../../../../lib/agents';
import { agentPrn } from '../../../../../../lib/agent-prn';
import { agentsCapabilities } from '../../../../../../lib/capabilities';
import { mayI } from '../../../../../../lib/console';
import { PAGE_SIZE } from '../../../../../../lib/page-token';

export type AgentDetail =
  | {
      readonly kind: 'ok';
      readonly agent: Agent;
      readonly inboxes: AgentsResult<{ inboxes: Inbox[]; nextPageToken: string }>;
      readonly operations: boolean;
      readonly openable: Openable;
      /** The page offers Bind inbox. Cosmetic only: mayI() fails open, and the host decides. */
      readonly canBind: boolean;
    }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

/** Which inboxes of the page the caller may open: every one, or only the listed PRNs. */
export type Openable = { readonly all: boolean; readonly prns: readonly string[] };

const NOTHING: Openable = { all: false, prns: [] };

async function openableInboxes(orgId: string, agentPrnValue: string): Promise<Openable> {
  const client = await operatorClient();
  const result = await callAgents('ListOperatedInboxes', () =>
    client.listOperatedInboxes({ orgPrn: organizationPrn(orgId), agentPrn: agentPrnValue, needsAttention: false, pageSize: 2, pageToken: '' }),
  );
  if (!result.ok) return NOTHING;
  const rows = result.value.inboxes;
  const admin = rows.some((row) => row.access === InboxAccess.ADMIN || row.access === InboxAccess.ADMIN_SERVICE_ACCOUNT);
  return { all: admin, prns: rows.map((row) => row.inboxPrn) };
}

/** Bind inbox needs no `agents.authoring`, so an older host can bind too. An archived agent gets no inbox. */
async function offersBind(orgId: string, agent: Agent): Promise<boolean> {
  if (agent.archiveTime !== undefined) return false;
  const may = await mayI();
  return may('ManageAgents', organizationPrn(orgId));
}

export async function loadAgent(input: { orgId: string; agentId: string; pageToken: string }): Promise<AgentDetail> {
  const caps = await agentsCapabilities();
  if (!caps.reachable || !caps.registry) return { kind: 'unavailable' };
  const client = await agentClient();
  const prn = agentPrn(input.orgId, input.agentId);
  const found = await callAgents('GetAgent', () => client.getAgent({ agentPrn: prn }));
  if (!found.ok) return { kind: 'error', error: found.error };
  const agent = found.value.agent;
  if (agent === undefined || agent.orgPrn !== organizationPrn(input.orgId)) return { kind: 'not-found' };
  // The answer must be the agent of the URL. A host that names another agent gives no text on this page.
  const named = parseAgentPrn(agent.agentPrn);
  if (named === null || named.orgId.toLowerCase() !== input.orgId || named.agentId.toLowerCase() !== input.agentId) return { kind: 'not-found' };
  const [listed, canBind] = await Promise.all([
    callAgents('ListInboxes', () => client.listInboxes({ agentPrn: prn, pageSize: PAGE_SIZE, pageToken: input.pageToken })),
    offersBind(input.orgId, agent),
  ]);
  if (!listed.ok) return { kind: 'ok', agent, inboxes: listed, operations: caps.operations, openable: NOTHING, canBind };
  const openable = caps.operations && listed.value.inboxes.length > 0 ? await openableInboxes(input.orgId, prn) : NOTHING;
  return { kind: 'ok', agent, inboxes: { ok: true, value: { inboxes: listed.value.inboxes, nextPageToken: listed.value.nextPageToken } }, operations: caps.operations, openable, canBind };
}
