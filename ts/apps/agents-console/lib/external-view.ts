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
import { AgentEntryPath, AgentReachability, ExternalAgentProtocol, type ExternalAgent } from '@paigasus/sdk/agents';
import type { EntryPathName } from '../app/(console)/orgs/[org]/agents/external/external-state';
import { timeOf } from './time';

export type ExternalAgentRow = {
  readonly id: string;
  readonly label: string;
  /** The scheme, the host and the port. `null` for a text that is no http address. */
  readonly origin: string | null;
  readonly protocol: string;
  readonly enabled: boolean;
  readonly archived: boolean;
  readonly health: string;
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
  readonly checked: string | null;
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

function healthOf(value: AgentReachability | undefined): string {
  switch (value) {
    case undefined:
    case AgentReachability.UNSPECIFIED:
    case AgentReachability.NOT_CHECKED:
      return 'Not checked';
    case AgentReachability.REACHABLE:
      return 'Reachable';
    case AgentReachability.NOT_REACHABLE:
      return 'Not reachable';
    default:
      return 'Unknown';
  }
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
    health: healthOf(agent.observation?.reachability),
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
    checked: timeOf(agent.observation?.lastCheckTime),
  };
}
