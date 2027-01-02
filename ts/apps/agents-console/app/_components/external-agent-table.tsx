// SPDX-License-Identifier: Apache-2.0
//
// The external agents of one organization as a table (SMA-1041). The address of a row has no path, for
// every caller.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { ExternalAgentRow } from '../../lib/external-view';
import { externalAgentPath } from '../../lib/nav';
import { EXTERNAL_FRAMEWORK_COPY } from './external-copy';
import { externalAgentsTable, type ExternalAgentTableRow } from './external-agent-table-definition';

function rowOf(orgId: string, agent: ExternalAgentRow): ExternalAgentTableRow {
  return {
    id: agent.id,
    label: agent.label,
    origin: agent.origin,
    protocol: agent.protocol,
    enabled: agent.enabled,
    archived: agent.archived,
    status: agent.status,
    checked: agent.checked,
    framework: agent.framework,
    href: externalAgentPath(orgId, agent.id),
  };
}

export function ExternalAgentTable({ orgId, agents, pager }: { readonly orgId: string; readonly agents: readonly ExternalAgentRow[]; readonly pager: PagerProps | null }): ReactElement {
  return (
    <>
      <DataTable
        table={externalAgentsTable}
        rows={agents.map((agent) => rowOf(orgId, agent))}
        label="External agents"
        mode={{ kind: 'server', pager }}
        empty={{ title: 'This organization has no external agents.', headingLevel: 3 }}
        data-testid="external-agent-table"
      />
      {/* Only for a host that has framework values. */}
      {agents.some((agent) => agent.framework !== null) ? <p className="text-muted-foreground mt-2 text-sm">{EXTERNAL_FRAMEWORK_COPY.note}</p> : null}
    </>
  );
}
