// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The roles table (SMA-1117): the complete list sorts and filters in the browser.
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { RolesTable } from '../../app/(console)/roles/roles-table';
import { toRoles } from '../../app/(console)/roles/model';
import { ROLE_SCOPES } from '../../app/(console)/roles/role-catalog';
import { Providers } from '../../app/providers';

afterEach(() => {
  cleanup();
});

const list = (names: readonly string[]): string => `permit(principal == ?principal, action in [${names.map((name) => `Pgs::Iam::Action::"${name}"`).join(', ')}], resource in ?resource);`;

/** One row for each role of ROLE_SCOPES. Each role has a different number of actions, so a sort by "Actions" has one result. */
const ROLES = toRoles(
  Object.keys(ROLE_SCOPES).map((id, index) => ({
    id,
    kind: 'template',
    source:
      id === 'platform_admin'
        ? 'permit(principal == ?principal, action, resource in ?resource);'
        : id === 'org_admin'
          ? 'x'
          : list(Array.from({ length: index }, (_, i) => `Action${'a'.repeat(i + 1)}`)),
    description: id === 'mcp_user' ? 'Call the zebra tools.' : `About the role number ${String(index)}.`,
    system: true,
  })),
);

function mount() {
  return render(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      <RolesTable roles={ROLES} />
    </Providers>,
  );
}

const names = (): string[] =>
  within(screen.getByRole('table'))
    .queryAllByRole('link')
    .map((link) => link.textContent ?? '');

describe('RolesTable', () => {
  it('sorts by the number of actions: All is the highest, Unknown is last in both directions', async () => {
    const user = userEvent.setup();
    mount();
    expect(names()[0]).toBe('Platform admin');
    await user.click(screen.getByRole('button', { name: 'Actions' }));
    expect(names().slice(-2)).toEqual(['Platform admin', 'Org admin']);
    expect(names()[0]).toBe('Org member');
    await user.click(screen.getByRole('button', { name: 'Actions' }));
    expect(names()[0]).toBe('Platform admin');
    expect(names().at(-1)).toBe('Org admin');
  });

  it.each([
    ['its label', 'agent gateway', 'Agent gateway'],
    ['its key', 'model_credential', 'Model credential resealer'],
    ['its description', 'zebra', 'MCP user'],
  ])('finds a role by %s', async (_what, text, label) => {
    const user = userEvent.setup();
    mount();
    await user.type(screen.getByRole('searchbox', { name: 'Filter roles' }), text);
    expect(names()).toEqual([label]);
  });
});
