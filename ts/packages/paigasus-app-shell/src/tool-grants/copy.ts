// SPDX-License-Identifier: Apache-2.0
//
// The words of the Tools panel (SMA-917, SMA-1111), for all consoles. The notices follow spec § 5.9.
// No 'use client': a server page can read a text from here.

export type ToolGrantNoun = 'team' | 'project' | 'key';

// The two unions of the view. They are written here because app-shell does not import console-core.
type Enforcement = 'enforced' | 'off' | 'log-only' | 'no-tenant-set';
type Level = 'organization' | 'team' | 'project';

const ABOVE: Readonly<Record<Exclude<ToolGrantNoun, 'key'>, string>> = {
  team: 'the organization allows',
  project: 'its team allows',
};

const ADMIN_OF: Readonly<Record<Level, string>> = {
  organization: 'an organization admin',
  team: 'a team admin',
  project: 'a project admin',
};

const LEVEL_NAME: Readonly<Record<Level, string>> = {
  organization: 'organization',
  team: 'team',
  project: 'project',
};

export const TOOLS_COPY = {
  title: 'Tools',
  apiKeysOnly: 'Tool grants limit API keys only. They do not limit people who sign in.',
  notice: {
    off: 'Tool policies are off for this organization. The gateway does not apply tool grants.',
    'log-only': 'Tool policies are in log-only mode for this organization. The gateway logs a blocked tool call, but it does not stop it.',
    'no-tenant-set': 'This organization has no tool policy set. The gateway does not apply tool grants until an organization admin saves one and turns tool policies on.',
  } satisfies Readonly<Record<Exclude<Enforcement, 'enforced'>, string>>,
  inherits: (noun: ToolGrantNoun): string =>
    noun === 'key' ? 'This key has no grant. Only the levels above it limit its tools.' : `This ${noun} has no grant. It can use every tool that ${ABOVE[noun]}.`,
  restrict: 'Restrict tools',
  cancel: 'Cancel',
  save: 'Save tools',
  inheritAll: 'Inherit all',
  inheritConfirm: (noun: ToolGrantNoun): string => `Remove the grant? The ${noun} then gets every tool that the level above allows.`,
  inheritConfirmLabel: 'Remove grant',
  emptyWarning: 'No tool is selected. This blocks every tool.',
  emptyCatalog: 'There are no tools to select. The level above allows none, or the tool catalog is empty.',
  readOnly: 'You can see these tools, but you cannot change them here.',
  setBy: (who: string, level: Level | null, date: string | null): string => {
    const on = date === null ? '' : ` on ${date}`;
    if (level === null) return `Last saved by ${who}${on}.`;
    return `Last saved by ${who}, ${ADMIN_OF[level]}${date === null ? '' : `,${on}`}.`;
  },
  newMark: 'New, not selected',
  blockedAt: (level: Level | null): string => (level === null ? 'Blocked above.' : `Blocked by the ${LEVEL_NAME[level]} grant.`),
  notInCatalog: 'Not in the tool catalog now.',
  unavailableGroup: 'Not available now',
  saved: 'Tools saved.',
  inherited: 'The grant is removed. This item gets every tool that the level above allows.',
  unreached: 'No answer came back from the server. Reload the page and check the result.',
  denied: 'You cannot view the tools here.',
  disabled: 'Tool policies are not enabled on this IAM.',
} as const;
