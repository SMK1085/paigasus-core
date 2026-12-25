// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The role cell of the members table (SMA-1001 spec Part 2): at most two roles, then a button with
// the number of the others.
import { cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { RoleBadges } from '../../app/(console)/orgs/_members/role-badges';

class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;

afterEach(() => {
  cleanup();
});

const badges = (): string[] => [...document.querySelectorAll('[data-slot="badge"]')].map((node) => node.textContent ?? '');

describe('RoleBadges', () => {
  it.each([
    [[], ['⚠ No role'], null],
    [['org_member'], ['Org member'], null],
    [['mcp_user', 'org_admin'], ['Org admin', 'MCP user'], null],
    [['mcp_user', 'org_admin', 'agent_admin'], ['Org admin', 'Agent admin'], '+1'],
    [['mcp_user', 'org_admin', 'agent_admin', 'org_member'], ['Org admin', 'Org member'], '+2'],
  ])('shows_%j_as_at_most_two_badges', (roleKeys, shown, more) => {
    render(<RoleBadges roleKeys={roleKeys} level="organization" />);
    expect(badges()).toEqual(shown);
    expect(screen.queryByRole('button')?.textContent ?? null).toBe(more);
  });

  it.each(['click', 'Enter'])('opens_the_other_roles_by_%s', async (how) => {
    const user = userEvent.setup();
    render(<RoleBadges roleKeys={['mcp_user', 'org_admin', 'agent_admin', 'org_member']} level="organization" />);
    const button = screen.getByRole('button', { name: '+2 more roles: Agent admin, MCP user' });
    expect(screen.queryByText('MCP user')).toBeNull();
    if (how === 'click') {
      await user.click(button);
    } else {
      await user.tab();
      expect(document.activeElement).toBe(button);
      await user.keyboard('{Enter}');
    }
    const others = screen.getByRole('dialog', { name: 'Other roles' });
    expect(others.textContent).toContain('Agent admin');
    expect(others.textContent).toContain('MCP user');
  });
});
