// SPDX-License-Identifier: Apache-2.0
//
// An external agent as a page shows it (SMA-1041). The text of an agent (label, description, address) is
// the input of an admin: a page shows it as plain text, and never as a link.
//
// THE ADDRESS. A path of a URL can hold a private name. So a list shows the origin only, for every
// caller. The host itself removes the path for a caller without ManageExternalAgents, and it says so with
// `address_redacted`.
import 'server-only';
import { organizationPrn, parseAgentPrn } from '@paigasus/console-core';
import { AgentCredentialResult, AgentEntryPath, AgentReachability, ExternalAgentProtocol, type ExternalAgent } from '@paigasus/sdk/agents';
import type { EntryPathName } from '../app/(console)/orgs/[org]/agents/external/external-state';
import { externalStatusOf, type CredentialOutcome, type ExternalStatus, type Reachability } from './external-status';
import { timeOf } from './time';

export type ExternalAgentRow = {
  readonly id: string;
  readonly label: string;
  /** The scheme, the host and the port. `null` for a text that is no http address. */
  readonly origin: string | null;
  readonly protocol: string;
  readonly enabled: boolean;
  readonly archived: boolean;
  readonly status: ExternalStatus;
  /** The time of the last check of the gateway, or `null` before the first check. */
  readonly checked: string | null;
};

export type ExternalAgentView = ExternalAgentRow & {
  readonly prn: string;
  readonly description: string;
  /** The full address and the health path, or `null` when the host removed the path. */
  readonly address: { readonly url: string; readonly healthPath: string } | null;
  readonly entryPaths: EntryPathName[];
  readonly allowSystemMessages: boolean;
  /** A credential is stored. The host never gives the value back. */
  readonly credentialSet: boolean;
  /** An int64 as text, so a client component can hold it. */
  readonly version: string;
  /** The path of the gateway that calls this agent. */
  readonly gatewayRoute: string;
  readonly created: string | null;
  readonly updated: string | null;
  readonly archivedAt: string | null;
  /** The reason code of the last probe. The page shows a sentence for it, never the code. */
  readonly reason: string;
  /** The time of the last check that reached the agent. */
  readonly lastSuccess: string | null;
  readonly credentialResult: CredentialOutcome;
  /** The time of the call that gave `credentialResult`. */
  readonly credentialChecked: string | null;
};

const ENTRY_PATHS: ReadonlyMap<AgentEntryPath, EntryPathName> = new Map([
  [AgentEntryPath.INTERACTIVE, 'interactive'],
  [AgentEntryPath.AGENT_CALL, 'agent-call'],
  [AgentEntryPath.INBOX, 'inbox'],
]);

export function originOf(url: string): string | null {
  if (!URL.canParse(url)) return null;
  const parsed = new URL(url);
  return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.origin : null;
}

// An absent or unknown value says nothing about the agent.
function reachabilityOf(value: AgentReachability | undefined): Reachability {
  if (value === AgentReachability.REACHABLE) return 'reachable';
  return value === AgentReachability.NOT_REACHABLE ? 'not-reachable' : 'not-checked';
}

function credentialOutcomeOf(value: AgentCredentialResult | undefined): CredentialOutcome {
  if (value === AgentCredentialResult.ACCEPTED) return 'accepted';
  return value === AgentCredentialResult.REFUSED ? 'refused' : 'not-known';
}

/** `null` for an agent of another organization, or for a PRN that this app cannot read. */
export function toExternalRow(orgId: string, agent: ExternalAgent): ExternalAgentRow | null {
  const prn = parseAgentPrn(agent.agentPrn);
  if (prn === null || prn.orgId.toLowerCase() !== orgId || agent.orgPrn !== organizationPrn(orgId)) return null;
  return {
    id: prn.agentId.toLowerCase(),
    label: agent.label,
    origin: originOf(agent.url),
    protocol: agent.protocol === ExternalAgentProtocol.AG_UI ? 'AG-UI' : 'Unknown',
    enabled: agent.enabled,
    archived: agent.archiveTime !== undefined,
    status: externalStatusOf(reachabilityOf(agent.observation?.reachability), agent.observation?.reachabilityReason ?? '', credentialOutcomeOf(agent.observation?.credentialResult)),
    checked: timeOf(agent.observation?.lastCheckTime),
  };
}

export function toExternalView(orgId: string, agent: ExternalAgent): ExternalAgentView | null {
  const row = toExternalRow(orgId, agent);
  if (row === null) return null;
  return {
    ...row,
    prn: agent.agentPrn,
    description: agent.description,
    address: agent.addressRedacted ? null : { url: agent.url, healthPath: agent.healthPath },
    entryPaths: agent.entryPaths.flatMap((path) => ENTRY_PATHS.get(path) ?? []),
    allowSystemMessages: agent.allowSystemMessages,
    credentialSet: agent.credentialSet,
    version: String(agent.version),
    gatewayRoute: `/agents/${agent.label}/ag-ui`,
    created: timeOf(agent.createTime),
    updated: timeOf(agent.updateTime),
    archivedAt: timeOf(agent.archiveTime),
    reason: agent.observation?.reachabilityReason ?? '',
    lastSuccess: timeOf(agent.observation?.lastSuccessTime),
    credentialResult: credentialOutcomeOf(agent.observation?.credentialResult),
    credentialChecked: timeOf(agent.observation?.credentialCheckTime),
  };
}
