// SPDX-License-Identifier: Apache-2.0
//
// The agents of one organization as a table. The text of an agent (name, model) is an organization
// admin's input. It is a React text child here, so React escapes it.
import type { ReactElement } from 'react';
import { Badge, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { Agent } from '@paigasus/sdk/agents';
import { uuidOfPrn } from '../../lib/agent-prn';
import { AGENTS_BASE_PATH } from '../../lib/nav';

// Years 0000 to 9999: the range in which toISOString writes four digits.
const MIN_MS = -62_135_596_800_000;
const MAX_MS = 253_402_300_799_000;

/** A protobuf Timestamp as a UTC time of whole seconds, or null when it is unset or out of range. */
function timeOf(value: { readonly seconds: bigint } | undefined): { iso: string; text: string } | null {
  if (value === undefined) return null;
  const ms = Number(value.seconds) * 1000;
  if (!Number.isFinite(ms) || ms < MIN_MS || ms > MAX_MS) return null;
  const iso = new Date(ms).toISOString();
  return { iso: `${iso.slice(0, 19)}Z`, text: `${iso.slice(0, 10)} ${iso.slice(11, 16)} UTC` };
}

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
          const updated = timeOf(agent.updateTime);
          return (
            <TableRow key={agent.agentPrn}>
              <TableCell>
                {/* No prefetch: a prefetch of each row calls the agent host once for each agent. */}
                {id === null ? (
                  agent.name
                ) : (
                  <Link prefetch={false} href={`${AGENTS_BASE_PATH}/orgs/${orgId}/agents/${id}`}>
                    {agent.name}
                  </Link>
                )}
                {agent.archiveTime === undefined ? null : (
                  <>
                    {' '}
                    <Badge tone="muted">Archived</Badge>
                  </>
                )}
              </TableCell>
              <TableCell>{agent.model}</TableCell>
              <TableCell>{String(agent.version)}</TableCell>
              <TableCell>{updated === null ? '' : <time dateTime={updated.iso}>{updated.text}</time>}</TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
