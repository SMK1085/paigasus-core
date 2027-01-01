// SPDX-License-Identifier: Apache-2.0
//
// The ONE function that gives the tabs of a team or a project (SMA-1019 spec § 5.1), and the path
// of each node. A new tab is one entry here. An organization has no tabs: the side menu has its
// pages (SMA-1095). The hrefs are FULL paths, as the ingress sees them.
// No 'server-only': these are pure functions over ids.
import { GATEWAY_BASE_PATH } from './base-path';

export type NodeRef =
  | { readonly kind: 'organization'; readonly orgId: string }
  | { readonly kind: 'team'; readonly orgId: string; readonly teamId: string }
  | { readonly kind: 'project'; readonly orgId: string; readonly projectId: string };

/** A node with tabs. */
export type TabbedNode = Exclude<NodeRef, { kind: 'organization' }>;

export type NodeTabId = 'overview' | 'models' | 'usage';
export type NodeTab = { readonly id: NodeTabId; readonly label: string; readonly href: string };

/** The path of a node's Overview tab. */
export function nodePath(node: NodeRef): string {
  const org = `${GATEWAY_BASE_PATH}/orgs/${node.orgId}`;
  switch (node.kind) {
    case 'organization':
      return org;
    case 'team':
      return `${org}/teams/${node.teamId}`;
    case 'project':
      return `${org}/projects/${node.projectId}`;
  }
}

/** The list of the single requests of a node. */
export function logsPath(node: NodeRef): string {
  return `${nodePath(node)}/logs`;
}

/** The page of one usage record. The URL holds the scope path and the record id, and nothing else. */
export function recordPath(node: NodeRef, id: string): string {
  return `${logsPath(node)}/${encodeURIComponent(id)}`;
}

/**
 * `usage`: whether usage is available on this deployment (lib/usage.ts). Then "Usage" is the last tab.
 * The tab asks no permission: a caller with no right gets the 403 view there.
 */
export function nodeTabs(node: TabbedNode, { usage }: { readonly usage: boolean }): readonly NodeTab[] {
  const path = nodePath(node);
  return [
    { id: 'overview', label: 'Overview', href: path },
    { id: 'models', label: 'Models', href: `${path}/models` },
    ...(usage ? [{ id: 'usage', label: 'Usage', href: `${path}/usage` } as const] : []),
  ];
}
