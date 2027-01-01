// SPDX-License-Identifier: Apache-2.0
//
// The state, the status and the framework of one external agent (SMA-1041, SMA-1047). The contract has no
// framework value yet, so the pages show "unknown".
import type { ReactElement } from 'react';
import { Badge } from '@paigasus/ui';
import type { ExternalStatus } from '../../lib/external-status';
import type { ExternalAgentRow } from '../../lib/external-view';
import { EXTERNAL_STATUS_COPY } from './external-copy';

export const UNKNOWN_FRAMEWORK = 'unknown';

/** The state that an admin sets. An archived agent has only the badge "Archived". */
export function ExternalAgentState({ agent }: { readonly agent: Pick<ExternalAgentRow, 'enabled' | 'archived'> }): ReactElement {
  if (agent.archived) return <Badge tone="muted">Archived</Badge>;
  return agent.enabled ? <Badge>Enabled</Badge> : <Badge tone="muted">Disabled</Badge>;
}

/** What the gateway and the calls found out about the agent. */
export function ExternalAgentStatus({ status }: { readonly status: ExternalStatus }): ReactElement {
  const { text, tone } = EXTERNAL_STATUS_COPY[status];
  return <Badge tone={tone}>{text}</Badge>;
}
