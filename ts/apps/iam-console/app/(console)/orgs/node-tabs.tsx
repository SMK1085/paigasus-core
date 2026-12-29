// SPDX-License-Identifier: Apache-2.0
//
// The tabs of a node page and of its sub-pages (SMA-1097). A SERVER component. A tab that the user cannot
// see is left out, also on its own page; then no tab is current. A hidden tab refuses no page: IAM decides.
import type { ReactElement } from 'react';
import { TabNav, type TabNavItem } from '@paigasus/app-shell';
import type { NodeLevel } from './_members/roles';

/** The answers of mayI() that select the tabs. It holds no count. */
export type NodeAccess = {
  readonly settings: boolean;
  readonly members: boolean;
  /** `tab`: the user can list OR create the children. `list`: the user can list them. */
  readonly childList: { readonly tab: boolean; readonly list: boolean };
  readonly tools: boolean;
};

export type NodeTabId = 'overview' | 'members' | 'teams' | 'projects' | 'tools' | 'settings';

const NAV_LABEL: Readonly<Record<NodeLevel, string>> = {
  organization: 'Organization sections',
  team: 'Team sections',
  project: 'Project sections',
};

/** A project has no child list. */
const CHILD_TAB: Readonly<Record<NodeLevel, { readonly id: 'teams' | 'projects'; readonly label: string } | null>> = {
  organization: { id: 'teams', label: 'Teams' },
  team: { id: 'projects', label: 'Projects' },
  project: null,
};

export function nodeTabItems(level: NodeLevel, base: string, access: NodeAccess): readonly TabNavItem[] {
  const item = (id: NodeTabId, label: string, path: string): TabNavItem => ({ id, label, href: `${base}${path}` });
  const child = CHILD_TAB[level];
  const items = [item('overview', 'Overview', '')];
  if (access.members) items.push(item('members', 'Members', '/members'));
  if (child !== null && access.childList.tab) items.push(item(child.id, child.label, `/${child.id}`));
  // The organization has no Tools page, so it gets no Tools tab for any access value.
  if (level !== 'organization' && access.tools) items.push(item('tools', 'Tools', '/tools'));
  if (access.settings) items.push(item('settings', 'Settings', '/general'));
  return items;
}

export function NodeTabs({ level, base, access, current }: { readonly level: NodeLevel; readonly base: string; readonly access: NodeAccess; readonly current: NodeTabId }): ReactElement {
  return <TabNav label={NAV_LABEL[level]} items={nodeTabItems(level, base, access)} current={current} />;
}
