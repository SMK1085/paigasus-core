// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Link } from '../src/nav/link';
import { EmptyState } from '../src/components/empty-state';

describe('EmptyState', () => {
  it('renders the title as a heading', () => {
    render(<EmptyState title="No API keys yet" />);
    expect(screen.getByRole('heading', { name: 'No API keys yet' })).toBeInTheDocument();
  });

  it('uses a level 2 heading by default', () => {
    render(<EmptyState title="No API keys yet" />);
    expect(screen.getByRole('heading', { level: 2, name: 'No API keys yet' })).toHaveClass('text-foreground', 'text-sm', 'font-medium');
  });

  it('uses a level 3 heading with headingLevel={3}', () => {
    render(<EmptyState title="No API keys yet" headingLevel={3} />);
    expect(screen.getByRole('heading', { level: 3, name: 'No API keys yet' })).toHaveClass('text-foreground', 'text-sm', 'font-medium');
    expect(screen.queryByRole('heading', { level: 2 })).toBeNull();
  });

  it.each([1, 2, 3, 4] as const)('renders a heading of level %i', (level) => {
    render(<EmptyState title="Could not load" headingLevel={level} />);
    expect(screen.getByRole('heading', { level, name: 'Could not load' })).toHaveClass('text-foreground', 'text-sm', 'font-medium');
  });

  it('renders the optional description', () => {
    render(<EmptyState title="No API keys yet" description="Create one to get started." />);
    expect(screen.getByText('Create one to get started.')).toBeInTheDocument();
  });

  it('exposes the action slot by role', () => {
    render(<EmptyState title="No API keys yet" action={<Link href="/keys/new">Create key</Link>} />);
    expect(screen.getByRole('link', { name: 'Create key' })).toBeInTheDocument();
  });

  it('has no axe violations', async () => {
    render(<EmptyState title="No API keys yet" description="Create one to get started." action={<Link href="/keys/new">Create key</Link>} />);
    await expectNoAxeViolations();
  });
});
