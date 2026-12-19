// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/agents/[agent]. It checks the capability `agents.registry` first. It also reports `agents.operations`: only then does a row link to the inbox page.
//
// A row of the inbox table links to the inbox page only when the caller may open that inbox. ListInboxes
// needs ManageAgents, and GetOperatedInbox needs ownership or ManageAgents on the org, so an inbox of the
// list is not always an inbox that the caller may open. The loader asks ListOperatedInboxes for the
// inboxes of this agent, which gives exactly the inboxes that the caller may open, and the table links
// only those. It asks only when the host has `agents.operations`. A failed call gives no link, never an error.
// It calls GetAgent, and then it checks that the agent belongs to the organization of the URL. Only
// after that check does it call ListInboxes, so a wrong organization costs one call and shows no text.
// The host answers an unknown agent id with PermissionDenied, so that case is an `error`, not `not-found`.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { Agent, Inbox } from '@paigasus/sdk/agents';
import { agentClient, callAgents, operatorClient, type AgentsResult } from '../../../../../../lib/agents';
import { agentPrn } from '../../../../../../lib/agent-prn';
import { agentsCapabilities } from '../../../../../../lib/capabilities';
import { PAGE_SIZE } from '../../../../../../lib/page-token';

export type AgentDetail =
  | { readonly kind: 'ok'; readonly agent: Agent; readonly inboxes: AgentsResult<{ inboxes: Inbox[]; nextPageToken: string }>; readonly operations: boolean; readonly openable: readonly string[] }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

/** The most pages of ListOperatedInboxes that the loader reads for one agent. */
const OPENABLE_MAX_PAGES = 10;
const OPENABLE_PAGE_SIZE = 100;

/** The PRNs of the inboxes of `agentPrn` that the caller may open. A failed call ends the list early: the rows after it get no link. */
async function openableInboxes(orgId: string, agentPrnValue: string): Promise<string[]> {
  const client = await operatorClient();
  const prns: string[] = [];
  let pageToken = '';
  for (let page = 0; page < OPENABLE_MAX_PAGES; page += 1) {
    const token = pageToken;
    const result = await callAgents('ListOperatedInboxes', () =>
      client.listOperatedInboxes({ orgPrn: organizationPrn(orgId), agentPrn: agentPrnValue, needsAttention: false, pageSize: OPENABLE_PAGE_SIZE, pageToken: token }),
    );
    if (!result.ok) break;
    for (const inbox of result.value.inboxes) prns.push(inbox.inboxPrn);
    pageToken = result.value.nextPageToken;
    if (pageToken === '') break;
  }
  return prns;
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
  const listed = await callAgents('ListInboxes', () => client.listInboxes({ agentPrn: prn, pageSize: PAGE_SIZE, pageToken: input.pageToken }));
  if (!listed.ok) return { kind: 'ok', agent, inboxes: listed, operations: caps.operations, openable: [] };
  const openable = caps.operations && listed.value.inboxes.length > 0 ? await openableInboxes(input.orgId, prn) : [];
  return { kind: 'ok', agent, inboxes: { ok: true, value: { inboxes: listed.value.inboxes, nextPageToken: listed.value.nextPageToken } }, operations: caps.operations, openable };
}
