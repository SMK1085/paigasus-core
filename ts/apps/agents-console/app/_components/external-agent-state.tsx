// SPDX-License-Identifier: Apache-2.0
//
// The state, the status and the framework of one external agent (SMA-1041, SMA-1047, SMA-1054). An older
// agent host has no framework value, so the pages then show "unknown".
import type { ReactElement } from 'react';
import { Badge } from '@paigasus/ui';
import { frameworkName, UNKNOWN_FRAMEWORK, type ShownFramework } from '../../lib/external-framework';
import type { ExternalStatus } from '../../lib/external-status';
import type { ExternalAgentRow } from '../../lib/external-view';
import { EXTERNAL_FRAMEWORK_COPY, EXTERNAL_STATUS_COPY } from './external-copy';
import { Untrusted } from './untrusted';

/** The mark of the source of a value. An unknown value has none. */
function sourceText(framework: ShownFramework): string | null {
  if (framework.kind === 'declared') return EXTERNAL_FRAMEWORK_COPY.declared;
  if (framework.kind === 'unknown' || framework.kind === 'unmarked') return null;
  return framework.confidence === null || framework.confidence === 'not-known' ? EXTERNAL_FRAMEWORK_COPY.detected : `${EXTERNAL_FRAMEWORK_COPY.detected}, ${framework.confidence} confidence`;
}

/** The framework to show with its source. `null` is an older agent host. */
export function ExternalAgentFramework({ framework }: { readonly framework: ShownFramework | null }): ReactElement {
  if (framework === null || framework.kind === 'unknown') return <>{UNKNOWN_FRAMEWORK}</>;
  return (
    <>
      <Untrusted>{frameworkName(framework.name)}</Untrusted>
      {framework.kind === 'unmarked' ? null : <span className="text-muted-foreground block text-xs">{sourceText(framework)}</span>}
    </>
  );
}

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
