// SPDX-License-Identifier: Apache-2.0
//
// The node tabs (SMA-1019 spec § 5.1, SMA-1095): one function gives the tabs of a team and of a
// project. The shell's TabNav renders them; the page tests check the rendered links.
import { describe, expect, it } from 'vitest';
import { nodePath, nodeTabs, type TabbedNode } from '../../lib/node-tabs';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';

const NODES: readonly (readonly [TabbedNode, string])[] = [
  [{ kind: 'team', orgId: ORG, teamId: TEAM }, `/gateway/orgs/${ORG}/teams/${TEAM}`],
  [{ kind: 'project', orgId: ORG, projectId: PROJECT }, `/gateway/orgs/${ORG}/projects/${PROJECT}`],
];

describe('nodeTabs', () => {
  it.each(NODES)('gives the path, and the Overview and Models tabs, of %o', (node, path) => {
    expect(nodePath(node)).toBe(path);
    expect(nodeTabs(node, { usage: false })).toEqual([
      { id: 'overview', label: 'Overview', href: path },
      { id: 'models', label: 'Models', href: `${path}/models` },
    ]);
  });

  it.each(NODES)('adds the Usage tab last when usage is available, for %o', (node, path) => {
    expect(nodeTabs(node, { usage: true }).map((tab) => [tab.id, tab.label, tab.href])).toEqual([
      ['overview', 'Overview', path],
      ['models', 'Models', `${path}/models`],
      ['usage', 'Usage', `${path}/usage`],
    ]);
  });
});
