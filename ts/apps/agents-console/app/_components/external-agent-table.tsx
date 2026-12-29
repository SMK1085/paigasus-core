// SPDX-License-Identifier: Apache-2.0
//
// The external agents of one organization as a table (SMA-1041). The label and the address are the input
// of an admin: they are plain text, and the address is never a link. The address has no path, for every
// caller. The contract has no framework value yet, so the column shows "unknown".
import type { ReactElement } from 'react';
import { Badge, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { ExternalAgentRow } from '../../lib/external-view';
import { externalAgentPath } from '../../lib/nav';
import { Untrusted } from './untrusted';

export const UNKNOWN_FRAMEWORK = 'unknown';

/** The state that an admin sets. An archived agent has only the badge "Archived". */
export function ExternalAgentState({ agent }: { readonly agent: Pick<ExternalAgentRow, 'enabled' | 'archived'> }): ReactElement {
  if (agent.archived) return <Badge tone="muted">Archived</Badge>;
  return agent.enabled ? <Badge>Enabled</Badge> : <Badge tone="muted">Disabled</Badge>;
}

export function ExternalAgentTable({ orgId, agents }: { readonly orgId: string; readonly agents: readonly ExternalAgentRow[] }): ReactElement {
  return (
    <Table data-testid="external-agent-table">
      <TableHeader>
        <TableRow>
          <TableHead>Label</TableHead>
          <TableHead>URL</TableHead>
          <TableHead>Protocol</TableHead>
          <TableHead>State</TableHead>
          <TableHead>Framework</TableHead>
          <TableHead>Health</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {agents.map((agent) => (
          <TableRow key={agent.id}>
            <TableCell className="min-w-40 wrap-anywhere">
              {/* No prefetch: a prefetch of each row calls the agent host once for each agent. */}
              <Link prefetch={false} href={externalAgentPath(orgId, agent.id)}>
                <Untrusted>{agent.label}</Untrusted>
              </Link>
            </TableCell>
            <TableCell className="min-w-40 wrap-anywhere">{agent.origin === null ? 'Unknown' : <Untrusted>{agent.origin}</Untrusted>}</TableCell>
            <TableCell>{agent.protocol}</TableCell>
            <TableCell>
              <ExternalAgentState agent={agent} />
            </TableCell>
            <TableCell>{UNKNOWN_FRAMEWORK}</TableCell>
            <TableCell>{agent.health}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
