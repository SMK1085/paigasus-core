// SPDX-License-Identifier: Apache-2.0
//
// The agents of one organization as a table. This server component builds one view row for each agent.
// Only the view rows go to the browser: the instructions, the tools and the egress domains of an agent
// do not. The definition of the table is in `agent-table-definition.tsx`.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { Agent } from '@paigasus/sdk/agents';
import { uuidOfPrn } from '../../lib/agent-prn';
import { AGENTS_BASE_PATH } from '../../lib/nav';
import { timeOf } from '../../lib/time';
import { agentsTable, type AgentTableRow } from './agent-table-definition';

function rowOf(orgId: string, agent: Agent): AgentTableRow {
  const id = uuidOfPrn(agent.agentPrn);
  return {
    prn: agent.agentPrn,
    href: id === null ? null : `${AGENTS_BASE_PATH}/orgs/${orgId}/agents/${id}`,
    name: agent.name,
    model: agent.model,
    version: String(agent.version),
    archived: agent.archiveTime !== undefined,
    updated: timeOf(agent.updateTime),
  };
}

export function AgentTable({ orgId, agents, pager = null }: { readonly orgId: string; readonly agents: readonly Agent[]; readonly pager?: PagerProps | null }): ReactElement {
  return (
    <DataTable
      table={agentsTable}
      rows={agents.map((agent) => rowOf(orgId, agent))}
      label="Agents"
      mode={{ kind: 'server', pager }}
      empty={{ title: 'This organization has no agents.', headingLevel: 3 }}
      data-testid="agent-table"
    />
  );
}
