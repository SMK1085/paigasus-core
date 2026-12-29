// SPDX-License-Identifier: Apache-2.0
//
// The stat cards of a node overview (SMA-1097). A SERVER component. A card is one link to its tab.
import type { ReactElement } from 'react';
import { EmptyState, StatCard, StatGrid } from '@paigasus/ui';
import type { NodeLevel } from './_members/roles';
import type { NodeStatsData, Stat } from './stat';

/** A project has no child list. */
const CHILD_CARD: Readonly<Record<NodeLevel, { readonly id: 'teams' | 'projects'; readonly label: string } | null>> = {
  organization: { id: 'teams', label: 'Teams' },
  team: { id: 'projects', label: 'Projects' },
  project: null,
};

function card(id: string, label: string, base: string, stat: Stat): ReactElement {
  return <StatCard key={id} data-testid={`stat-${id}`} label={label} value={stat.value} href={`${base}/${id}`} {...(stat.note === null ? {} : { note: stat.note })} />;
}

export function NodeStats({ level, base, stats }: { readonly level: NodeLevel; readonly base: string; readonly stats: NodeStatsData }): ReactElement {
  const child = CHILD_CARD[level];
  const cards: ReactElement[] = [];
  if (stats.members !== null) cards.push(card('members', 'Members', base, stats.members));
  if (child !== null && stats.childList !== null) cards.push(card(child.id, child.label, base, stats.childList));
  if (cards.length === 0) return <EmptyState title="Nothing to show here" description="You have no access to the lists of this item." />;
  return <StatGrid>{cards}</StatGrid>;
}
