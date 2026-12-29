// SPDX-License-Identifier: Apache-2.0
//
// The stat cards of the organization page. SERVER component: it counts the two first pages that the page
// already has, so it makes no call. A "+" after a value says that the list has a next page. The row fields
// are the text of a uint64, so the sums use BigInt.
import type { ReactElement } from 'react';
import { StatCard, StatGrid } from '@paigasus/ui';
import type { AgentsCapabilities } from '../../lib/capabilities';
import type { AttentionRow } from '../../lib/operator-view';
import { agentsPath, approvalsPath, inboxesPath } from '../../lib/nav';
import { pathWith } from '../../lib/page-token';
import type { AgentList, AttentionList } from '../(console)/orgs/[org]/load';

const OPERATED_NOTE = 'in the inboxes that you operate';

type CardState = { readonly value: string | null; readonly href?: string; readonly note?: string };

/** The state of a card with no number. The target page of a `forbidden` answer answers 403, so it gets no link. */
function noValue(list: AgentList | AttentionList, href: string): CardState {
  if (list.kind === 'error' && list.error.presentation === 'forbidden') return { value: null, note: 'No access' };
  return { value: null, note: 'Not available', href };
}

const count = (value: number | bigint, nextPageToken: string): string => `${String(value)}${nextPageToken === '' ? '' : '+'}`;

export function OrgStats({
  orgId,
  caps,
  agents,
  attention,
}: {
  readonly orgId: string;
  readonly caps: AgentsCapabilities;
  readonly agents: AgentList;
  readonly attention: AttentionList;
}): ReactElement {
  const attentionHref = pathWith(inboxesPath(orgId), { inboxes: 'attention' });
  /** A card of the attention rows. `of` gives the number for the rows of the first page. */
  const operated = (list: Exclude<AttentionList, { kind: 'absent' }>, href: string, of: (rows: readonly AttentionRow[]) => number | bigint): CardState =>
    list.kind === 'ok' ? { value: count(of(list.rows), list.nextPageToken), note: OPERATED_NOTE, href } : noValue(list, href);
  const sum = (rows: readonly AttentionRow[], field: 'openApprovals' | 'deadEvents'): bigint => rows.reduce((total, row) => total + BigInt(row[field]), 0n);

  return (
    <StatGrid>
      {agents.kind === 'unavailable' ? null : (
        <StatCard
          data-testid="stat-agents"
          label="Agents"
          {...(agents.kind === 'ok' ? { value: count(agents.agents.length, agents.nextPageToken), href: agentsPath(orgId) } : noValue(agents, agentsPath(orgId)))}
        />
      )}
      {attention.kind === 'absent' ? null : (
        <>
          <StatCard data-testid="stat-attention" label="Inboxes that need attention" {...operated(attention, attentionHref, (rows) => rows.length)} />
          {caps.approvals ? <StatCard data-testid="stat-approvals" label="Open approvals" {...operated(attention, approvalsPath(orgId), (rows) => sum(rows, 'openApprovals'))} /> : null}
          <StatCard data-testid="stat-failed-events" label="Failed events" {...operated(attention, attentionHref, (rows) => sum(rows, 'deadEvents'))} />
        </>
      )}
    </StatGrid>
  );
}
