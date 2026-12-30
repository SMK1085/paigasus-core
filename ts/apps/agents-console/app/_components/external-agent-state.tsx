// SPDX-License-Identifier: Apache-2.0
//
// The state and the framework of one external agent (SMA-1041). The contract has no framework value yet,
// so the pages show "unknown".
import type { ReactElement } from 'react';
import { Badge } from '@paigasus/ui';
import type { ExternalAgentRow } from '../../lib/external-view';

export const UNKNOWN_FRAMEWORK = 'unknown';

/** The state that an admin sets. An archived agent has only the badge "Archived". */
export function ExternalAgentState({ agent }: { readonly agent: Pick<ExternalAgentRow, 'enabled' | 'archived'> }): ReactElement {
  if (agent.archived) return <Badge tone="muted">Archived</Badge>;
  return agent.enabled ? <Badge>Enabled</Badge> : <Badge tone="muted">Disabled</Badge>;
}
