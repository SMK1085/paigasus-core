// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import type { ReactElement } from 'react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { LinkProvider, type LinkProps } from '../src/nav/link';
import { SettingsList, SettingsListItem } from '../src/components/settings-list';

function Sample(): ReactElement {
  return (
    <SettingsList label="Organization settings">
      <SettingsListItem href="/iam/orgs/x/members" title="Members" description="Manage members and roles" icon={<span>M</span>} meta="3 members" />
      <SettingsListItem href="/iam/orgs/x/teams" title="Teams" description="Manage teams" />
    </SettingsList>
  );
}

function StubLink({ href, className, children }: LinkProps): ReactElement {
  return (
    <a href={href} className={className} data-stub="">
      {children}
    </a>
  );
}

describe('SettingsList', () => {
  it('renders a list with the label', () => {
    render(<Sample />);
    expect(screen.getByRole('list', { name: 'Organization settings' })).toBeInTheDocument();
  });

  it('has the card surface', () => {
    render(<Sample />);
    expect(screen.getByRole('list', { name: 'Organization settings' })).toHaveClass('bg-card');
  });

  it('each item is one link named by its title and description', () => {
    render(<Sample />);
    expect(screen.getByRole('link', { name: /Members.*Manage members and roles/ })).toHaveAttribute('href', '/iam/orgs/x/members');
    expect(screen.getAllByRole('link')).toHaveLength(2);
  });

  it('renders meta text on the right', () => {
    render(<Sample />);
    expect(screen.getByText('3 members')).toBeInTheDocument();
  });

  it('uses the provided Link component', () => {
    render(
      <LinkProvider link={StubLink}>
        <Sample />
      </LinkProvider>,
    );
    expect(screen.getByRole('link', { name: /Members/ })).toHaveAttribute('data-stub');
  });

  it('has no axe violations', async () => {
    render(<Sample />);
    await expectNoAxeViolations();
  });
});
