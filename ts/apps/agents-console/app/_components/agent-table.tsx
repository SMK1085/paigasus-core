// SPDX-License-Identifier: Apache-2.0
//
// The agents of one organization as a table. The text of an agent (name, model) is an organization
// admin's input. It is a React text child here, so React escapes it.
import type { ReactElement } from 'react';
import { Badge, DateTime, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { Agent } from '@paigasus/sdk/agents';
import { uuidOfPrn } from '../../lib/agent-prn';
import { AGENTS_BASE_PATH } from '../../lib/nav';
import { timeOf } from '../../lib/time';
import { Untrusted } from './untrusted';

export function AgentTable({ orgId, agents }: { readonly orgId: string; readonly agents: readonly Agent[] }): ReactElement {
  return (
    <Table data-testid="agent-table">
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead>Model</TableHead>
          <TableHead>Version</TableHead>
          <TableHead>Updated</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {agents.map((agent) => {
          const id = uuidOfPrn(agent.agentPrn);
          return (
            <TableRow key={agent.agentPrn}>
              <TableCell className="min-w-40 wrap-anywhere">
                {/* No prefetch: a prefetch of each row calls the agent host once for each agent. */}
                {id === null ? (
                  <Untrusted>{agent.name}</Untrusted>
                ) : (
                  <Link prefetch={false} href={`${AGENTS_BASE_PATH}/orgs/${orgId}/agents/${id}`}>
                    <Untrusted>{agent.name}</Untrusted>
                  </Link>
                )}
                {agent.archiveTime === undefined ? null : (
                  <>
                    {' '}
                    <Badge tone="muted">Archived</Badge>
                  </>
                )}
              </TableCell>
              <TableCell className="min-w-32 wrap-anywhere">{agent.model}</TableCell>
              <TableCell>{String(agent.version)}</TableCell>
              <TableCell>
                <DateTime value={timeOf(agent.updateTime)} fallback="" />
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
